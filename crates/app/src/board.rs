//! A widget whose children each say where they go, given its size.
//!
//! The month and the hours are both drawn this way: every event is a real
//! widget, so it can take focus and a screen reader can name it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

type Place = Rc<dyn Fn(f64, f64) -> Rect>;
type Paint = Box<dyn Fn(&Pen, f64, f64)>;
type Resized = Rc<dyn Fn(f64, f64)>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect { x, y, w, h }
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }

    pub fn gdk(&self) -> gdk::Rectangle {
        gdk::Rectangle::new(self.x as i32, self.y as i32, self.w.max(1.0) as i32, self.h.max(1.0) as i32)
    }
}

/// Draws behind the children, in the text colour or the accent.
pub struct Pen<'a> {
    snapshot: &'a gtk::Snapshot,
    text: gdk::RGBA,
}

impl Pen<'_> {
    pub fn fill(&self, rect: Rect, strength: f32) {
        let color = gdk::RGBA::new(self.text.red(), self.text.green(), self.text.blue(), strength);
        let (x, y) = (rect.x.round() as f32, rect.y.round() as f32);
        self.snapshot.append_color(&color, &graphene::Rect::new(x, y, rect.w.round() as f32, rect.h.round() as f32));
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Board {
        pub children: RefCell<Vec<(gtk::Widget, Place)>>,
        pub paint: RefCell<Option<Paint>>,
        pub resized: RefCell<Option<Resized>>,
        pub size: Cell<(i32, i32)>,
        pub height: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Board {
        const NAME: &'static str = "ZoharaBoard";
        type Type = super::Board;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("board");
            class.set_accessible_role(gtk::AccessibleRole::Group);
        }
    }

    impl ObjectImpl for Board {
        fn dispose(&self) {
            // Popovers hang on it too, so take whatever there is.
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Board {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let least = if orientation == gtk::Orientation::Vertical { self.height.get() } else { 0 };
            (least, least, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let children = self.children.borrow();
            for (child, place) in children.iter() {
                let rect = place(f64::from(width), f64::from(height));
                let shown = rect.w >= 1.0 && rect.h >= 1.0;
                child.set_child_visible(shown);
                if !shown {
                    continue;
                }
                let (least_width, ..) = child.measure(gtk::Orientation::Horizontal, -1);
                let width = least_width.max(rect.w.round() as i32);
                let (least_height, ..) = child.measure(gtk::Orientation::Vertical, width);
                let height = least_height.max(rect.h.round() as i32);
                let at = graphene::Point::new(rect.x.round() as f32, rect.y.round() as f32);
                child.allocate(width, height, -1, Some(gsk::Transform::new().translate(&at)));
            }
            drop(children);
            let mut child = self.obj().first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                if let Ok(popover) = widget.downcast::<gtk::Popover>() {
                    popover.present();
                }
            }
            if self.size.replace((width, height)) != (width, height) {
                let resized = self.resized.borrow().clone();
                if let Some(resized) = resized {
                    // Not now: it may change the children being placed.
                    glib::idle_add_local_once(move || resized(f64::from(width), f64::from(height)));
                }
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            if let Some(paint) = &*self.paint.borrow() {
                let pen = Pen { snapshot, text: widget.color() };
                paint(&pen, f64::from(widget.width()), f64::from(widget.height()));
            }
            for (child, _) in self.children.borrow().iter() {
                if child.is_child_visible() {
                    widget.snapshot_child(child, snapshot);
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct Board(ObjectSubclass<imp::Board>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Board {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Board {
    /// Puts `child` where `place` says, for a board of a width and height.
    /// An empty place hides it.
    pub fn put(&self, child: &impl IsA<gtk::Widget>, place: impl Fn(f64, f64) -> Rect + 'static) {
        let child = child.clone().upcast();
        gtk::prelude::WidgetExt::insert_before(&child, self, gtk::Widget::NONE);
        self.imp().children.borrow_mut().push((child, Rc::new(place)));
    }

    pub fn take(&self, child: &impl IsA<gtk::Widget>) {
        let child = child.upcast_ref::<gtk::Widget>();
        self.imp().children.borrow_mut().retain(|(other, _)| other != child);
        if child.parent().as_ref() == Some(self.upcast_ref()) {
            child.unparent();
        }
    }

    pub fn clear(&self) {
        for (child, _) in self.imp().children.take() {
            child.unparent();
        }
    }

    pub fn set_paint(&self, paint: impl Fn(&Pen, f64, f64) + 'static) {
        self.imp().paint.replace(Some(Box::new(paint)));
        self.queue_draw();
    }

    /// Called after the size has changed, and never from inside a layout.
    pub fn connect_resized(&self, resized: impl Fn(f64, f64) + 'static) {
        self.imp().resized.replace(Some(Rc::new(resized)));
    }

    pub fn set_height(&self, height: i32) {
        if self.imp().height.replace(height) != height {
            self.queue_resize();
        }
    }
}

/// The height of a line of small text, which grows with the system's text size.
pub fn line_height(widget: &impl IsA<gtk::Widget>) -> f64 {
    let layout = widget.create_pango_layout(Some("Ágپ"));
    f64::from(layout.pixel_size().1)
}
