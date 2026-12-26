.PHONY: db db-down run setup import test test-db check

db:            ## start the local PostgreSQL
	docker compose up -d --wait

db-down:       ## stop it (data is kept in the orbit-pg volume)
	docker compose down

run:           ## run the engine; needs .env
	cargo build -p orbit-cli
	set -a && . ./.env && set +a && if test -z "$${ORBIT_MAC_TOKEN_FILE:-}" && test -f "$$HOME/.config/orbit/mac-token"; then export ORBIT_MAC_TOKEN_FILE="$$HOME/.config/orbit/mac-token"; fi && ORBIT_SETUP_BIN="$${ORBIT_SETUP_BIN:-$${CARGO_TARGET_DIR:-$(CURDIR)/target}/debug/orbit}" ORBIT_BACKUP_COMPOSE_FILE="$(CURDIR)/docker-compose.yml" cargo run -p orbit-server

setup:         ## connect local AI clients; needs a running engine and .env
	set -a && . ./.env && set +a && cargo run -q -p orbit-cli -- setup

import:        ## import Claude Code and Codex history into the running server
	set -a && . ./.env && set +a && cargo run -q -p orbit-cli -- import claude-code && cargo run -q -p orbit-cli -- import codex

test:          ## unit tests (no database needed)
	cargo test --workspace

test-db:       ## database tests; needs `make db` and .env
	set -a && . ./.env && set +a && cargo test --workspace -- --ignored

check:         ## what CI runs, minus the database
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace

.PHONY: mac-setup mac-companion
mac-setup:     ## build the native companion and prepare its private configuration
	mkdir -p target
	swiftc -O -parse-as-library mac/companion.swift mac/sensors.swift mac/activity.swift -o target/orbit-mac
	install -d -m 700 "$$HOME/.config/orbit"
	install -m 755 target/orbit-mac "$$HOME/.config/orbit/orbit-mac"
	@umask 077; set -C; test -e "$$HOME/.config/orbit/mac-token" || openssl rand -hex 32 > "$$HOME/.config/orbit/mac-token"
	@umask 077; set -C; test -e "$$HOME/.config/orbit/mac-url" || echo http://127.0.0.1:8787 > "$$HOME/.config/orbit/mac-url"

mac-companion: ## print one Mac performance snapshot
	"$$HOME/.config/orbit/orbit-mac" sample

.PHONY: mobile mobile-pair service-install service-uninstall service-status
mobile:        ## start Orbit, Mac telemetry and private Tailscale HTTPS
	@python3 mac/mobile.py

mobile-pair:   ## issue a single-use full Orbit owner code
	@python3 mac/mobile.py pair

service-install: mac-setup ## install and start Orbit as a background macOS LaunchAgent
	cargo build -p orbit-server -p orbit-cli
	sh mac/service.sh install

service-uninstall: ## stop and remove the background macOS LaunchAgent
	sh mac/service.sh uninstall

service-status: ## check Orbit background macOS LaunchAgent status
	sh mac/service.sh status

.PHONY: lid-test lid-install lid-uninstall
target/orbit-lid: mac/lid.swift mac/sensors.swift
	mkdir -p target
	swiftc -O -parse-as-library $^ -o $@

lid-test: target/orbit-lid
	swiftc -D LID_TEST -parse-as-library mac/lid.swift mac/sensors.swift mac/lid_test.swift -o target/orbit-lid-test
	target/orbit-lid-test

lid-install: lid-test
	sudo /bin/sh mac/lid-service.sh install "$$(id -u)"

lid-uninstall:
	sudo /bin/sh mac/lid-service.sh uninstall "$$(id -u)"

.PHONY: live-install
live-install:   ## build and install the optional Orbit Live app on this Mac
	sh mac/live-install.sh

.PHONY: icons
icons:         ## redraw the app icons from install/icon.svg (macOS)
	@set -e; dir=crates/orbit-server/src/ui/install; tmp=$$(mktemp -d); trap 'rm -rf "$$tmp"' EXIT; \
	sed 's/ rx="115"//' $$dir/icon.svg > $$tmp/square.svg; \
	grep -v '<rect' $$dir/icon.svg | sed 's/#a9f2cc/#ffffff/' > $$tmp/badge.svg; \
	draw() { sips -s format png -Z $$2 "$$1" --out $$dir/$$3 >/dev/null; }; \
	draw $$dir/icon.svg 192 icon-192.png; draw $$dir/icon.svg 512 icon-512.png; \
	draw $$tmp/square.svg 512 maskable-512.png; draw $$tmp/square.svg 180 touch-180.png; \
	draw $$tmp/badge.svg 96 badge-96.png
