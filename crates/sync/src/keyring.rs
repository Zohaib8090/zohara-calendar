//! Keeps sign-ins in the system's keyring (GNOME Keyring, KWallet or any
//! other that speaks the Secret Service). There is no fallback to a file: with
//! no keyring there is no connected account.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, proxy};

use crate::web::Trouble;

type Result<T> = std::result::Result<T, Trouble>;
type Attributes<'a> = HashMap<&'a str, &'a str>;
/// Session, parameters, value, content type.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

const NAME: &str = "org.freedesktop.secrets";
/// How long a question to unlock the keyring waits for the person.
const PATIENCE: Duration = Duration::from_secs(180);

#[proxy(
    interface = "org.freedesktop.Secret.Service",
    default_service = "org.freedesktop.secrets",
    default_path = "/org/freedesktop/secrets",
    gen_blocking = false
)]
trait Secrets {
    fn open_session(&self, algorithm: &str, input: &Value<'_>) -> zbus::Result<(OwnedValue, OwnedObjectPath)>;
    fn search_items(&self, attributes: &Attributes<'_>) -> zbus::Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)>;
    fn unlock(&self, objects: &[ObjectPath<'_>]) -> zbus::Result<(Vec<OwnedObjectPath>, OwnedObjectPath)>;
    fn read_alias(&self, name: &str) -> zbus::Result<OwnedObjectPath>;
    fn create_collection(
        &self,
        properties: HashMap<&str, Value<'_>>,
        alias: &str,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;
}

#[proxy(
    interface = "org.freedesktop.Secret.Collection",
    default_service = "org.freedesktop.secrets",
    gen_blocking = false
)]
trait Collection {
    fn create_item(
        &self,
        properties: HashMap<&str, Value<'_>>,
        secret: &(ObjectPath<'_>, &[u8], &[u8], &str),
        replace: bool,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;
    #[zbus(property(emits_changed_signal = "false"))]
    fn locked(&self) -> zbus::Result<bool>;
}

#[proxy(interface = "org.freedesktop.Secret.Item", default_service = "org.freedesktop.secrets", gen_blocking = false)]
trait Item {
    fn get_secret(&self, session: &ObjectPath<'_>) -> zbus::Result<Secret>;
    fn delete(&self) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(interface = "org.freedesktop.Secret.Prompt", default_service = "org.freedesktop.secrets", gen_blocking = false)]
trait Prompt {
    fn prompt(&self, window: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn completed(&self, dismissed: bool, result: Value<'_>) -> zbus::Result<()>;
}

fn trouble(error: zbus::Error) -> Trouble {
    let missing = match &error {
        zbus::Error::MethodError(name, _, _) => name.ends_with("ServiceUnknown") || name.contains(".Spawn."),
        _ => false,
    };
    Trouble::Keyring(if missing {
        "This computer has no keyring, such as KWallet or GNOME Keyring, to keep the sign-in in".into()
    } else {
        eprintln!("the keyring answered: {error}");
        "The system’s keyring did not work".into()
    })
}

fn locked() -> Trouble {
    Trouble::Keyring("The system’s keyring is locked".into())
}

pub struct Keyring {
    bus: Connection,
}

impl Keyring {
    pub fn new(bus: &Connection) -> Self {
        Keyring { bus: bus.clone() }
    }

    /// The keyring may put a question of its own on the screen. Without `ask`
    /// it does not, and what is locked stays locked.
    async fn answer(&self, prompt: &OwnedObjectPath, ask: bool) -> Result<Option<OwnedValue>> {
        if prompt.as_str() == "/" {
            return Ok(None);
        }
        if !ask {
            return Err(locked());
        }
        let wait = async {
            let prompt = PromptProxy::builder(&self.bus).path(prompt.clone())?.build().await?;
            let mut done = prompt.receive_completed().await?;
            prompt.prompt("").await?;
            let Some(done) = done.next().await else { return Ok(None) };
            let done = done.args()?;
            zbus::Result::Ok(if done.dismissed { None } else { Some(done.result.try_to_owned()?) })
        };
        let done = tokio::time::timeout(PATIENCE, wait).await.map_err(|_| locked())?;
        done.map_err(trouble)?.map(Some).ok_or_else(locked)
    }

    async fn unlocked(&self, service: &SecretsProxy<'_>, path: &OwnedObjectPath, ask: bool) -> Result<()> {
        let (_, prompt) = service.unlock(&[path.as_ref()]).await.map_err(trouble)?;
        self.answer(&prompt, ask).await.map(drop)
    }

    async fn collection(&self, service: &SecretsProxy<'_>) -> Result<OwnedObjectPath> {
        let usual = service.read_alias("default").await.map_err(trouble)?;
        if usual.as_str() != "/" {
            return Ok(usual);
        }
        // A new user has no keyring yet. It asks for a password for one.
        let label = HashMap::from([("org.freedesktop.Secret.Collection.Label", Value::from(self.usual_name().await))]);
        let (made, prompt) = service.create_collection(label, "default").await.map_err(trouble)?;
        if made.as_str() != "/" {
            return Ok(made);
        }
        let made = self.answer(&prompt, true).await?.ok_or_else(locked)?;
        OwnedObjectPath::try_from(made).map_err(|error| trouble(error.into()))
    }

    /// KDE opens the wallet of this one name when somebody logs in. Any other
    /// would ask for its password every day.
    async fn usual_name(&self) -> &'static str {
        const KDE: [&str; 3] = ["org.kde.kwalletd6", "org.kde.kwalletd5", "org.kde.secretservicecompat"];
        let Ok(bus) = zbus::fdo::DBusProxy::new(&self.bus).await else { return "Default" };
        for name in KDE {
            if let Ok(name) = name.try_into()
                && bus.name_has_owner(name).await.unwrap_or(false)
            {
                return "kdewallet";
            }
        }
        "Default"
    }

    async fn find(&self, service: &SecretsProxy<'_>, account: &str) -> Result<Option<OwnedObjectPath>> {
        let (open, shut) = service.search_items(&attributes(account)).await.map_err(trouble)?;
        Ok(open.into_iter().chain(shut).next())
    }

    pub async fn keep(&self, account: &str, label: &str, secret: &str) -> Result<()> {
        let service = SecretsProxy::new(&self.bus).await.map_err(trouble)?;
        let (_, session) = service.open_session("plain", &Value::from("")).await.map_err(trouble)?;
        let path = self.collection(&service).await?;
        let collection = CollectionProxy::builder(&self.bus).path(path.clone()).map_err(trouble)?;
        let collection = collection.build().await.map_err(trouble)?;
        if collection.locked().await.unwrap_or(false) {
            self.unlocked(&service, &path, true).await?;
        }
        let properties = HashMap::from([
            ("org.freedesktop.Secret.Item.Label", Value::from(label)),
            ("org.freedesktop.Secret.Item.Attributes", Value::from(attributes(account))),
        ]);
        let secret = (session.as_ref(), &[][..], secret.as_bytes(), "text/plain");
        let (_, prompt) = collection.create_item(properties, &secret, true).await.map_err(trouble)?;
        self.answer(&prompt, true).await.map(drop)
    }

    /// `None` when there is no sign-in for this account.
    pub async fn read(&self, account: &str, ask: bool) -> Result<Option<String>> {
        let service = SecretsProxy::new(&self.bus).await.map_err(trouble)?;
        let Some(path) = self.find(&service, account).await? else { return Ok(None) };
        self.unlocked(&service, &path, ask).await?;
        let (_, session) = service.open_session("plain", &Value::from("")).await.map_err(trouble)?;
        let item = ItemProxy::builder(&self.bus).path(path).map_err(trouble)?.build().await.map_err(trouble)?;
        let secret = item.get_secret(&session.as_ref()).await.map_err(trouble)?;
        Ok(String::from_utf8(secret.2).ok())
    }

    pub async fn forget(&self, account: &str) -> Result<()> {
        let service = SecretsProxy::new(&self.bus).await.map_err(trouble)?;
        while let Some(path) = self.find(&service, account).await? {
            self.unlocked(&service, &path, true).await?;
            let item = ItemProxy::builder(&self.bus).path(path.clone()).map_err(trouble)?;
            let prompt = item.build().await.map_err(trouble)?.delete().await.map_err(trouble)?;
            self.answer(&prompt, true).await?;
            if self.find(&service, account).await? == Some(path) {
                return Err(Trouble::Keyring("The keyring did not let go of the sign-in".into()));
            }
        }
        Ok(())
    }

    /// Tells when a keyring appears on the bus, as one does when a session starts.
    pub fn name() -> &'static str {
        NAME
    }
}

fn attributes(account: &str) -> Attributes<'_> {
    HashMap::from([("application", "os.zohara.Calendar"), ("account", account)])
}
