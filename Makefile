SESSIONDIR ?= /usr/share/wayland-sessions
PREFIX ?= /usr/local
DESTDIR ?=
PROFILE ?= release
BIN = $(DESTDIR)$(PREFIX)/bin
SESSIONS = $(DESTDIR)$(SESSIONDIR)
TARGET = target/$(PROFILE)/jff

.PHONY: install uninstall

install:
	@test -x $(TARGET) || { echo "run 'tools/install-jff.sh' first, or 'cargo build --profile $(PROFILE)' (as your user)"; exit 1; }
	install -Dm755 $(TARGET) $(BIN)/jff
	install -Dm755 resources/jff-session $(BIN)/jff-session
	mkdir -p $(SESSIONS)
	sed 's|@PREFIX@|$(PREFIX)|g' resources/jff.desktop.in > $(SESSIONS)/jff.desktop
	chmod 644 $(SESSIONS)/jff.desktop
	@echo "installed ($(PROFILE)): jff now shows up in the session list of your login manager"

uninstall:
	rm -f $(BIN)/jff $(BIN)/jff-session $(SESSIONS)/jff.desktop
