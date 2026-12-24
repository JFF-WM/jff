SESSIONDIR ?= /usr/share/wayland-sessions
PROTOCOLSDIR ?= /usr/share/wayland-protocols
PREFIX ?= /usr/local
DESTDIR ?=
PROFILE ?= release
BIN = $(DESTDIR)$(PREFIX)/bin
SESSIONS = $(DESTDIR)$(SESSIONDIR)
PROTOCOLS = $(DESTDIR)$(PROTOCOLSDIR)
TARGET = target/$(PROFILE)/jff

.PHONY: install uninstall

install:
	@test -x $(TARGET) || { echo "run 'tools/install-jff.sh' first, or 'cargo build --profile $(PROFILE)' (as your user)"; exit 1; }
	install -Dm755 $(TARGET) $(BIN)/jff
	install -Dm755 target/$(PROFILE)/jff-keep $(BIN)/jff-keep
	install -Dm755 resources/jff-session $(BIN)/jff-session
	mkdir -p $(SESSIONS)
	sed 's|@PREFIX@|$(PREFIX)|g' resources/jff.desktop.in > $(SESSIONS)/jff.desktop
	chmod 644 $(SESSIONS)/jff.desktop
	install -Dm644 protocols/content-frame-rate-v1.xml $(PROTOCOLS)/staging/content-frame-rate/content-frame-rate-v1.xml
	@echo "installed ($(PROFILE)): jff now shows up in the session list of your login manager"

uninstall:
	rm -f $(BIN)/jff $(BIN)/jff-keep $(BIN)/jff-session $(SESSIONS)/jff.desktop
	rm -f $(PROTOCOLS)/staging/content-frame-rate/content-frame-rate-v1.xml
	-rmdir $(PROTOCOLS)/staging/content-frame-rate 2>/dev/null
