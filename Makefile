# Variables
NAME=$(shell awk -F' *= *' '/^name/ {gsub(/"/, "", $$2); print $$2; exit}' Cargo.toml)
VERSION=$(shell awk -F' *= *' '/^version/ {gsub(/"/, "", $$2); print $$2; exit}' Cargo.toml)
# Ask git for the hooks folder: in a worktree .git is a file, not a folder.
# Empty outside a git checkout (such as an unpacked crate). Keep "=", not ":=",
# so only the targets that use HOOK call git.
HOOK=$(addsuffix /pre-commit,$(shell git rev-parse --git-path hooks 2>/dev/null))
NO_GIT=echo "ERROR: not a git checkout, '$@' needs git" >&2; exit 1

.PHONY: all build test check audit outdated clean help tools update init-git
.PHONY: check-precommit test-release

all: check audit build test ## Run checks, audit, then build and test

build: ## Build the project in debug mode
	cargo build

release: ## Build the project in release mode
	cargo build --release

test-quiet: ## Run tests, quietly
	cargo nextest run --all-features --status-level fail

test: ## Run tests
	cargo nextest run --all-features

test-release: ## Run tests in release mode
	cargo nextest run --all-features --release

check-precommit:
	@if [ -z "$(HOOK)" ]; then echo "pre-commit: not a git checkout, skipping hook check"; exit 0; fi; \
	diff -uN "$(HOOK)" .git-pre-commit-template || ( \
          echo "+-------------------------------------------------------+"; \
          echo "| ERROR: pre-commit outdated, 'make init-git' to update |"; \
          echo "+-------------------------------------------------------+"; \
	   exit 1) && \
	echo "pre-commit: ✅ Up to date: $(HOOK) (.git-pre-commit-template)"

# Run the hook with bash rather than as "$(HOOK)" alone: GNU Make on Windows
# breaks the quotes of a command that is just one quoted word when it hands it
# to sh -c. The hook is a bash script, so this changes nothing elsewhere.
precommit: check-precommit
	@[ -n "$(HOOK)" ] || { $(NO_GIT); }
	bash "$(HOOK)"

verify-msrv:
	cargo msrv verify

check: check-precommit verify-msrv ## Check precommit, run clippy and check formatting
	cargo clippy --all-targets --all-features
	cargo fmt --all --check

fix: ## Apply clippy recommendations and fmt fixes
	cargo fmt --all
	cargo clippy --fix --lib -p $(NAME)

audit: ## Check for security vulnerabilities
	cargo audit

coverage:
	cargo tarpaulin

outdated: ## Check for out-of-date dependencies
	cargo outdated

update: ## Update dependencies to latest version
	cargo update

clean: ## Clean the build directory
	cargo clean

# The Rust version comes from rust-toolchain.toml, the tool versions from
# tool-versions. Both are read by CI too.
tools: ## Install the pinned Rust toolchain and cargo tools
	rustup toolchain install
	cargo install --locked $$(grep -v '^#' tool-versions)

init-git: ## Install precommit hooks
	@[ -n "$(HOOK)" ] || { $(NO_GIT); }
	install -m 755 .git-pre-commit-template "$(HOOK)"

help: ## Display this help screen
	@echo; echo "  Welcome to $(NAME)-v$(VERSION), available targets:"; echo
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) | sort | \
	awk 'BEGIN {FS = ":.*?## "}; {printf "    %-14s %s\n", $$1, $$2}'
	@echo
