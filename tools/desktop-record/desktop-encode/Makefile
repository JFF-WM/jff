# GPU encoder helper for tools/desktop-record.py. Needs the ffmpeg development files
# (libavcodec, libavfilter, libavformat, libavutil) and pkg-config.
#
#     make            # builds ./jff-desktop-encode
#     sudo make install

CC ?= cc
CFLAGS ?= -O2 -Wall -Wextra
PKGS = libavcodec libavfilter libavformat libavutil
PREFIX ?= /usr/local

jff-desktop-encode: desktop-encode.c
	$(CC) $(CFLAGS) $$(pkg-config --cflags $(PKGS)) -o $@ $< $$(pkg-config --libs $(PKGS))

install: jff-desktop-encode
	install -Dm755 jff-desktop-encode $(DESTDIR)$(PREFIX)/bin/jff-desktop-encode

clean:
	rm -f jff-desktop-encode

.PHONY: install clean
