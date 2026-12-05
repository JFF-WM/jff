# desktop-record

Records the whole desktop (every monitor, laid out as they are), or one window, to a video file,
using jff's `ext_desktop_image_capture_source_manager_v1` (or a window source from
`ext-foreign-toplevel-list-v1`) and `ext-image-copy-capture-v1`.

It has two ways to encode. The GPU path is the one meant for multi-monitor recording with
performance. The CPU path is the fallback.

```
tools/desktop-record/
  desktop-record.py            the recorder: talks to jff, picks the path, writes the file
  desktop-encode/
    desktop-encode.c           jff-desktop-encode, the GPU encoder helper (C, ffmpeg libraries)
    Makefile
```

## How it works

### GPU path (default when it works)

```
jff (GPU)                     desktop-record.py                jff-desktop-encode
─────────                     ─────────────────                ──────────────────
draws every monitor     <──   allocates 3 dmabufs (GBM) and
into the client's dmabuf      gives them to jff as wl_buffers
                              starts the helper, sends it the
                              dmabuf fds once              ──>  imports them into VAAPI
frame ready             ──>   "buffer N, time T"           ──>  dmabuf → NV12 (scale_vaapi)
                                                                → fps filter → hevc/h264_vaapi
                                                                → mp4
```

1. The script opens a capture session on the desktop source. jff answers with the picture size
   and, on the TTY backend, the dmabuf device and the formats and modifiers it can draw into.
2. The script opens that device's render node and allocates three buffers with libgbm, in an
   offered format (`Xrgb8888`, else `Argb8888`) and modifier. They become `wl_buffer`s through
   `zwp_linux_dmabuf_v1`. Three, because one is being drawn into while the last one is encoded.
3. It starts `jff-desktop-encode` over a socket and sends it the buffers' file descriptors once.
4. For each frame it asks jff to draw into the next buffer. jff composes all monitors into it on
   the GPU and says `ready` (damage included). The script sends the helper a short message:
   which buffer, and the time since the start.
5. The helper wraps that buffer as a DRM_PRIME frame (no copy), maps it into VAAPI, converts
   RGB to NV12 with `scale_vaapi` (BT.709, limited range), and encodes it on the GPU.

No pixel is read back to the CPU or copied by it. The Python process only moves small messages.

### CPU path

jff reads the picture back into a `wl_shm` buffer, the script pipes the raw frames into the
`ffmpeg` binary, and `libx264` (or `--codec`) encodes them. A big desktop costs a lot here:
4480x1080 is about 19 MB a frame.

### Steady frame rate

jff only answers a frame when something on the screen changed, so a still desktop sends nothing.
Frames are stamped with wall clock time and the `fps` filter repeats the last frame to keep a
constant rate. When the recording stops, the last frame is held until the time of the stop, so a
still screen at the end is not cut off.

### Monitors change

When a monitor is added, removed or changed, the size of the picture changes. The file is closed
and a new one starts, with `-2`, `-3`, ... in its name. The recording ends when the last monitor
goes away.

### Fallback

With `--gpu auto` (the default) any problem on the GPU path is printed and recording goes on with
the CPU path. That covers a missing helper, no dmabuf offered, a GPU that won't import the
buffers, or an encoder the GPU lacks. The first frame is the real test, so a failed GPU file is
deleted and the recording restarts on the CPU. With `--gpu on` the script stops with the reason
instead. Use `--gpu on` when checking that the GPU is really used.

## Requirements

GPU path:

- jff on the **TTY backend**, built with dmabuf support for the desktop source (the desktop
  source used to be `wl_shm` only). Check jff's log for
  `image-copy-capture: dmabuf offered for monitors`.
- A VAAPI GPU (Mesa AMD or Intel) and an ffmpeg built with VAAPI. `vainfo` should list
  `VAEntrypointEncSlice` for the codec you use.
- libgbm (used by the script through ctypes).
- The ffmpeg development files and pkg-config to build the helper
  (`libavcodec libavfilter libavformat libavutil`).

CPU path: the `ffmpeg` binary in `PATH`.

## Build

```
cd tools/desktop-record/desktop-encode
make
sudo make install     # optional: puts jff-desktop-encode in /usr/local/bin
```

The script looks for the helper at `desktop-encode/jff-desktop-encode` next to itself, then in
`PATH`, or at `--encoder PATH`.

## Use

```
python3 tools/desktop-record/desktop-record.py                    # /tmp/desktop-record.mp4 until Ctrl-C
python3 tools/desktop-record/desktop-record.py --seconds 10 --out /tmp/a.mp4
python3 tools/desktop-record/desktop-record.py --fps 60 --cursor
python3 tools/desktop-record/desktop-record.py --gpu on --codec hevc_vaapi --crf 26
python3 tools/desktop-record/desktop-record.py --gpu off --codec libx265 --crf 28 --preset veryfast
python3 tools/desktop-record/desktop-record.py --linear           # GPU won't import tiled buffers
python3 tools/desktop-record/desktop-record.py --list-windows     # the open windows
python3 tools/desktop-record/desktop-record.py --window 42        # one window
```

Run it inside the jff session (`WAYLAND_DISPLAY` set).

| Option                | Meaning                                                                                                             |
| --------------------- | ------------------------------------------------------------------------------------------------------------------- |
| `--out FILE`          | File to write (default `/tmp/desktop-record.mp4`).                                                                  |
| `--fps N`             | Frame rate of the file (default 30).                                                                                |
| `--seconds S`         | Stop after this long (0 = until Ctrl-C).                                                                            |
| `--cursor`            | Paint the pointer into the picture.                                                                                 |
| `--gpu auto\|on\|off` | `auto`: GPU when it works, else CPU. `on`: GPU or stop. `off`: CPU.                                                 |
| `--codec NAME`        | Encoder. Default `h264_vaapi` on the GPU (`hevc_vaapi` when the picture is over 4096 pixels), `libx264` on the CPU. |
| `--crf N`             | Quality for both paths (x264/x265 CRF, VAAPI quantizer), lower is better. Default 23.                               |
| `--preset NAME`       | x264/x265 preset, CPU path only.                                                                                    |
| `--ffmpeg-args "..."` | Extra ffmpeg options, CPU path only.                                                                                |
| `--linear`            | GPU path: only linear buffers. Try it if the helper can't import the buffer.                                        |
| `--encoder PATH`      | Path of `jff-desktop-encode`.                                                                                       |
| `--list-windows`      | Print the open windows (id, app id, title) and exit.                                                                |
| `--window ID`         | Record the window with this id (`42` or `jff-42`).                                                                  |
| `--app-id APP`        | Record the window with this app id (exact match).                                                                   |
| `--title TEXT`        | Record the window whose title contains `TEXT` (any case). With `--window` and `--app-id`, all must match.          |
| `--quiet`             | No progress line every 5 seconds.                                                                                   |

## Recording one window

List the windows. The first column is the id, the same one `jff msg windows` reports as `id`:

```
$ python3 tools/desktop-record/desktop-record.py --list-windows
1        foot                     build log
3        firefox                  Docs
```

Choose one with `--window ID`, or with `--app-id` and `--title`. If nothing matches, or more than
one window does, the script stops and lists the windows that matched, never picking one for you.
Then record it:

```
python3 tools/desktop-record/desktop-record.py --window 3 --seconds 10 --out /tmp/w.mp4
```

The picture is that window alone on a transparent background. The recording ends, and the file is
finished, when the window closes.

## Checking that the GPU is used

Run with `--gpu on`. The first line should end with `(GPU: h264_vaapi)` or `(GPU: hevc_vaapi)`.
While recording, `pgrep -a jff-desktop-encode` should list the helper and there should be no
`ffmpeg` process. `intel_gpu_top` or `amdgpu_top` shows the video engine busy.

## Troubleshooting

- **`Hardware does not support encoding at size ... (width 96-4096 ...)`**: most GPUs' H.264
  encoder stops at 4096 pixels a side, and two monitors can easily be wider. Use HEVC
  (`--codec hevc_vaapi`, the automatic choice above 4096) or AV1 (`--codec av1_vaapi`). Check the
  limits with `ffmpeg -hide_banner -h encoder=hevc_vaapi`.
- **`importing the buffer into VAAPI`**: the GPU won't take that dmabuf modifier. Try `--linear`.
- **`jff offers no dmabuf for the desktop`**: jff is not on the TTY backend, or it was built
  without the desktop dmabuf support. For a window the message says `the window`: the jff is
  too old to offer dmabuf for window sources (see "Limits").
- **`jff-desktop-encode is not built`**: run `make` in `desktop-encode/`.
- **Wrong colours**: the conversion is BT.709 limited range (`scale_vaapi` options
  `out_color_matrix` and `out_range`, ffmpeg 6.0 or newer). An older ffmpeg rejects them.

## The helper protocol

`jff-desktop-encode SOCKFD` is started by the script with one end of a `SOCK_SEQPACKET` socket.
The message layouts are in `desktop-encode.c` and must stay in step with `SETUP_FORMAT` and
`FRAME_FORMAT` in `desktop-record.py`.

| Direction       | Message                                                                                                                            |
| --------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| script → helper | setup (size, DRM format and modifier, plane layout, fps, quantizer, codec, render node, output path, audio source) with one dmabuf fd per buffer |
| helper → script | `OK` or `ERR <why>`                                                                                                                |
| script → helper | frame: buffer index and time in microseconds                                                                                       |
| helper → script | `OK` once the first frame went through the GPU, or `ERR <why>`                                                                     |
| script → helper | stop, with the time of the end                                                                                                     |
| helper → script | `DONE`                                                                                                                             |

If the script dies, the helper treats the closed socket as a stop and finishes the file.

## Limits

- 8 bits, SDR: the desktop picture has no HDR (monitors may differ in HDR mode).
- Audio only on the GPU path (`--audio SOURCE`, one source; no mixing of two).
- Monitors with a lower scale are drawn at the highest scale of any monitor, so their picture is
  sharp rather than stretched, and gaps between monitors are transparent black.
- A window resize changes the size of the picture, so it starts a new file (`-2`, `-3`, ...).
- No cursor in a window picture: `--cursor` is ignored with a warning.
- A window picture is always 8 bits (an HDR window is tone-mapped). Its pixels are premultiplied,
  so what is transparent is black in the file.
- The GPU path and `--audio` for a window need a jff that offers dmabuf for window sources.
  Without it the window is recorded on the CPU path (`--gpu on` stops with the reason).
- A window that is covered, or on another workspace, is still recorded.
