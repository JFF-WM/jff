# GPU encoder helper for tools/desktop-record.py. Needs the ffmpeg development files
# (libavcodec, libavdevice, libavfilter, libavformat, libavutil, libswresample) and
# pkg-config. ffmpeg has to be built with libpulse for the audio.
#
#     make            # builds ./jff-desktop-encode
#     sudo make install

CC ?= cc
CFLAGS ?= -O2 -Wall -Wextra
PKGS = libavcodec libavdevice libavfilter libavformat libavutil libswresample
PREFIX ?= /usr/local

jff-desktop-encode: desktop-encode.c
	$(CC) $(CFLAGS) $$(pkg-config --cflags $(PKGS)) -pthread -o $@ $< $$(pkg-config --libs $(PKGS))

install: jff-desktop-encode
	install -Dm755 jff-desktop-encode $(DESTDIR)$(PREFIX)/bin/jff-desktop-encode

clean:
	rm -f jff-desktop-encode

.PHONY: install clean
