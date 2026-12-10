PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
DATA_HOME ?= $(if $(XDG_DATA_HOME),$(XDG_DATA_HOME),$(PREFIX)/share)
SCHEMA_DIR ?= $(DATA_HOME)/theos/schemas.d

.PHONY: all build test clean install

all: build

build:
	@if [ "$$({ id -u; } 2>/dev/null || echo 1)" -eq 0 ]; then \
		echo "error: do not run 'make build' under root / sudo." >&2; \
		echo "Run 'make build' as your regular user." >&2; \
		exit 1; \
	fi
	cargo build --release --locked

test:
	cargo test --locked

clean:
	cargo clean

install: build
	install -d $(DESTDIR)$(BINDIR)
	install -m 755 target/release/osd $(DESTDIR)$(BINDIR)/osd
	install -d $(DESTDIR)$(SCHEMA_DIR)
	install -m 644 schemas/config.osd.json $(DESTDIR)$(SCHEMA_DIR)/config.osd.json
	@echo "installed osd to $(DESTDIR)$(BINDIR)/osd"
	@echo "installed schema to $(DESTDIR)$(SCHEMA_DIR)/config.osd.json"
