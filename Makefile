.DEFAULT_GOAL := help

# rustup puts cargo in ~/.cargo/bin, which only shells opened after the install
# have on the PATH; look there when it is not on it
CARGO ?= $(or $(shell command -v cargo),$(HOME)/.cargo/bin/cargo)

.PHONY: help build lint format test clean

help: ## List the available commands
	@awk 'BEGIN { FS = ":.*##" } /^[a-zA-Z0-9_-]+:.*##/ { printf "  %-12s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

build: ## Build the library of the extension in release mode into target/
	$(CARGO) build --workspace --release

lint: ## Check the format with rustfmt and run clippy, with every warning an error
	$(CARGO) fmt --all --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings

format: ## Format the code with rustfmt
	$(CARGO) fmt --all

test: ## Run the tests (no cluster and no assistant needed: they use fakes)
	$(CARGO) test --workspace

clean: ## Remove the build artifacts
	$(CARGO) clean
