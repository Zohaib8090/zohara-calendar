#!/bin/bash
# Builds the file that install.sh downloads, into dist/. To be able to connect
# to Google and Outlook it needs GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET and
# MICROSOFT_CLIENT_ID in the environment. See the README.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --locked
rm -rf dist
mkdir -p dist/zohara-calendar/bin dist/zohara-calendar/data
for program in zohara-calendar zohara-calendar-app zohara-calendar-service zohara-calendar-sync; do
    install -s -m 755 "${CARGO_TARGET_DIR:-target}/release/$program" dist/zohara-calendar/bin/
done
cp data/*.in data/icons/os.zohara.Calendar.svg LICENSE dist/zohara-calendar/data/
tar -C dist --owner=0 --group=0 -czf dist/zohara-calendar-x86_64.tar.gz zohara-calendar
cd dist && sha256sum zohara-calendar-x86_64.tar.gz >zohara-calendar-x86_64.tar.gz.sha256
