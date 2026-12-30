# Installs for the current user by default. For everyone:
#   make build && sudo make install PREFIX=/usr/local
PREFIX ?= $(HOME)/.local
BIN     = target/release/ripflac
NOTICES = target/THIRD-PARTY-LICENSES.txt
SHARE   = $(DESTDIR)$(PREFIX)/share
FILE   ?=

.DEFAULT_GOAL := help
.PHONY: help run build test lint fmt check icon licenses install uninstall refresh clean

help: ## Show this list
	@awk -F ':.*## ' '/^[a-z]+:.*## / {printf "  make %-10s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

run: ## Build and start (make run FILE=disc.cue)
	cargo run --release -- $(if $(FILE),"$(FILE)")

build: ## Build the optimised app
	cargo build --release --locked

test: ## Run all tests (needs ffmpeg and dbus-daemon)
	cargo test --workspace --locked

lint: ## Check formatting and common mistakes
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings

fmt: ## Format the code
	cargo fmt --all

check: lint test ## What CI runs: do this before a push

# Only needed after a change to the icon.
icon: ## Make the window icon from the SVG (needs rsvg-convert)
	rsvg-convert -w 128 -h 128 data/ripflac.svg -o data/ripflac.png

# Releases need it: most licenses of the libraries and fonts ask for a copy.
licenses: ## Collect the licenses of all libraries (needs cargo-about and python3)
	@mkdir -p target
	python3 data/licenses.py $(NOTICES)

# Doesn't build by itself, so that "sudo make install" never runs cargo as root.
install: ## Install the built app, menu entry and icon
	@test -x $(BIN) || { echo "Run 'make build' first."; exit 1; }
	install -Dm755 $(BIN) "$(DESTDIR)$(PREFIX)/bin/ripflac"
	install -Dm644 data/ripflac.svg "$(SHARE)/icons/hicolor/scalable/apps/ripflac.svg"
	install -Dm644 LICENSE "$(SHARE)/licenses/ripflac/LICENSE"
	@if [ -f $(NOTICES) ]; then install -m644 $(NOTICES) "$(SHARE)/licenses/ripflac/"; fi
	install -d "$(SHARE)/applications"
	sed 's|^Exec=ripflac|Exec=$(PREFIX)/bin/ripflac|' data/ripflac.desktop > "$(SHARE)/applications/ripflac.desktop"
	@$(MAKE) --no-print-directory refresh

uninstall: ## Remove what install added (settings are kept)
	rm -f "$(DESTDIR)$(PREFIX)/bin/ripflac" "$(SHARE)/applications/ripflac.desktop" \
	  "$(SHARE)/icons/hicolor/scalable/apps/ripflac.svg"
	rm -rf "$(SHARE)/licenses/ripflac"
	@$(MAKE) --no-print-directory refresh

# Tells the desktop about the change. Skipped for staged installs. An icon cache
# is only updated if there is one: a new one would hide icons added later.
refresh:
	@if [ -z "$(DESTDIR)" ]; then \
	  update-desktop-database -q "$(SHARE)/applications" 2>/dev/null; \
	  if [ -f "$(SHARE)/icons/hicolor/icon-theme.cache" ]; then gtk-update-icon-cache -qtf "$(SHARE)/icons/hicolor"; fi; \
	  touch "$(SHARE)/icons/hicolor" 2>/dev/null; \
	fi; true

clean: ## Delete build files (target/)
	cargo clean
