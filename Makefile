# PIC Editor — developer tasks. Run `make` (or `make help`) to list them.

CARGO   ?= cargo
BIN     := pe
ARGS    ?=
T       ?=
VERSION ?=
# Isolated config/state for trying the editor without touching your own files.
SANDBOX ?= /tmp/pic-editor-sandbox
HOST    := $(shell rustc -vV 2>/dev/null | sed -n 's/^host: //p')

.DEFAULT_GOAL := help

.PHONY: help build release run run-release sandbox sandbox-clean \
        test test-one test-all budgets bench screenshots lsp-smoke \
        lint fmt fmt-check check ci doc \
        install uninstall config-init config-check \
        size dist dist-linux release-prep tag clean distclean

help: ## Show this help
	@awk 'BEGIN {FS = ":.*## "; printf "Usage: make <target> [VAR=value]\n\n"} \
		/^## / {printf "\n\033[1m%s\033[0m\n", substr($$0, 4)} \
		/^[a-zA-Z0-9_-]+:.*## / {printf "  \033[36m%-15s\033[0m %s\n", $$1, $$2}' $(MAKEFILE_LIST)
	@printf "\nVariables: ARGS (run args), T (test filter), VERSION (release-prep), PUSH (tag), SANDBOX (=%s)\n" "$(SANDBOX)"

## Build and run

build: ## Debug build
	$(CARGO) build

release: ## Optimized build (target/release/pe)
	$(CARGO) build --release

run: ## Run a debug build, e.g. make run ARGS=src/main.rs
	$(CARGO) run -- $(ARGS)

run-release: release ## Run the optimized build, e.g. make run-release ARGS=big.txt
	./target/release/$(BIN) $(ARGS)

sandbox: release ## Run with an isolated config/state under SANDBOX (your files are untouched)
	@mkdir -p $(SANDBOX)/config $(SANDBOX)/state
	XDG_CONFIG_HOME=$(SANDBOX)/config XDG_STATE_HOME=$(SANDBOX)/state ./target/release/$(BIN) $(ARGS)

sandbox-clean: ## Delete the sandbox config/state
	rm -rf $(SANDBOX)

## Test

test: ## Unit and integration tests
	$(CARGO) test

test-one: ## Tests matching a filter, e.g. make test-one T=journal
	@test -n "$(T)" || { echo "usage: make test-one T=<filter>"; exit 1; }
	$(CARGO) test $(T) -- --nocapture

test-all: test budgets ## Tests plus performance budgets

budgets: ## Performance budgets (startup < 50 ms, 1 GB first frame < 100 ms)
	$(CARGO) test --release -- --ignored --test-threads=1 --nocapture budget_

bench: ## Informational timings (1 GB open, syntax highlighting)
	$(CARGO) test --release -- --ignored --nocapture open_1gb
	$(CARGO) test --release -- --ignored --nocapture syntax_timing

screenshots: ## Regenerate docs/images/screenshot*.svg from the real UI
	$(CARGO) test -- --ignored --test-threads=1 generate_screenshots

lsp-smoke: ## Smoke test against rust-analyzer (skipped if it isn't installed)
	$(CARGO) test -- --ignored --nocapture rust_analyzer

## Code quality

lint: ## Clippy with warnings as errors
	$(CARGO) clippy --all-targets -- -D warnings

fmt: ## Format the code
	$(CARGO) fmt

fmt-check: ## Fail if the code isn't formatted
	$(CARGO) fmt --check

check: fmt-check lint test ## Everything to run before committing

ci: check budgets ## What CI runs

doc: ## Build and open the API docs
	$(CARGO) doc --no-deps --document-private-items --open

## Install

install: ## Install `pe` into ~/.cargo/bin
	$(CARGO) install --path . --locked

uninstall: ## Remove the installed `pe`
	$(CARGO) uninstall pic-editor

config-init: release ## Write a starter ~/.config/pic-editor/config.toml (fails if it exists)
	./target/release/$(BIN) --init-config

config-check: release ## Validate ~/.config/pic-editor/config.toml
	./target/release/$(BIN) --check-config

## Release

size: release ## Show the release binary size
	@ls -lh target/release/$(BIN) | awk '{print $$5, $$9}'

dist: release ## Package a tarball for this machine into dist/
	@test -n "$(HOST)" || { echo "rustc not found"; exit 1; }
	@v=$$($(CARGO) pkgid | sed 's/.*[#@]//'); name="$(BIN)-v$$v-$(HOST)"; \
		rm -rf dist/$$name && mkdir -p dist/$$name && \
		cp target/release/$(BIN) README.md LICENSE NOTICE dist/$$name/ && \
		tar -C dist -czf dist/$$name.tar.gz $$name && rm -rf dist/$$name && \
		(cd dist && shasum -a 256 $$name.tar.gz > $$name.tar.gz.sha256) && \
		echo "dist/$$name.tar.gz"

dist-linux: ## Static Linux binaries plus .deb and .rpm packages in dist/ (needs zig, cargo-zigbuild, cargo-deb, cargo-generate-rpm)
	@for tool in cargo-zigbuild cargo-deb cargo-generate-rpm; do command -v $$tool >/dev/null || { echo "missing $$tool (pip3 install ziglang; cargo install cargo-zigbuild cargo-deb cargo-generate-rpm)"; exit 1; }; done
	rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
	@mkdir -p dist
	@for t in x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do \
		$(CARGO) zigbuild --release --locked --target $$t && \
		$(CARGO) deb --no-build --no-strip --target $$t --output dist/ && \
		$(CARGO) generate-rpm --target $$t --output dist/ || exit 1; \
	done
	@ls -l dist/*.deb dist/*.rpm

release-prep: ## Start a release PR: branch, version bump, changelog, e.g. make release-prep VERSION=0.2.0
	@scripts/release-prep.sh "$(VERSION)"

tag: ## After the release PR is merged: tag main with the Cargo.toml version (PUSH=1 also pushes it)
	@scripts/tag-release.sh $(if $(PUSH),--push,)

## Cleanup

clean: ## Remove build artifacts
	$(CARGO) clean

distclean: clean sandbox-clean ## Remove build artifacts, dist/ and the sandbox
	rm -rf dist
