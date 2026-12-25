#!/bin/bash
# Builds the file that install.sh downloads, into dist/.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --locked
rm -rf dist
mkdir -p dist/zohara-calendar/bin dist/zohara-calendar/data
for program in zohara-calendar zohara-calendar-app zohara-calendar-service; do
    install -s -m 755 "${CARGO_TARGET_DIR:-target}/release/$program" dist/zohara-calendar/bin/
done
cp data/*.in data/icons/os.zohara.Calendar.svg LICENSE dist/zohara-calendar/data/
tar -C dist --owner=0 --group=0 -czf dist/zohara-calendar-x86_64.tar.gz zohara-calendar
cd dist && sha256sum zohara-calendar-x86_64.tar.gz >zohara-calendar-x86_64.tar.gz.sha256
