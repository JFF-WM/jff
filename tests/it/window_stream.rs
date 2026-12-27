//! Tests for `jff_wm::feature::window_stream`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jff_wm::feature::window_stream::ffi::Encoder;
use jff_wm::feature::window_stream::h264::{
    annexb_nals, encode_ipc_header, EncodedAu, HeaderCache, FLAG_KEYFRAME, IPC_HEADER_LEN, NAL_IDR,
    NAL_PPS, NAL_SPS,
};
use jff_wm::feature::window_stream::ws::{
    check_handshake_request, random_token, websocket_accept_key, AuthLimiter, Reject, WsHub,
    WsPolicy,
};
use jff_wm::feature::window_stream::{
    capture_turn, compute_output_size, parse_output_stream_options, parse_stream_options,
    parse_stream_word, StreamCodec, StreamFormat, StreamMode, StreamOptions, StreamWord, TokenSpec,
    VideoFormat,
};

#[test]
fn a_monitor_is_streamed_with_the_same_parameters() {
    let opts = parse_output_stream_options(&["TRANSIENT-0", "fps=30", "cursor=off"]).unwrap();
    assert_eq!(opts.output.as_deref(), Some("TRANSIENT-0"));
    assert_eq!((opts.target, opts.fps, opts.cursor), (None, 30, false));
    assert!(parse_output_stream_options(&["DP-1"]).unwrap().cursor);
    assert!(parse_output_stream_options(&[]).is_err());
    assert!(parse_output_stream_options(&["DP-1", "cursor=maybe"]).is_err());
    assert!(parse_stream_options(&["1", "cursor=off"]).is_err());
}

#[test]
fn stream_options_parse_defaults_and_variants() {
    assert_eq!(
        parse_stream_options(&["42"]),
        Ok(StreamOptions {
            target: Some(42),
            output: None,
            cursor: true,
            fps: 60,
            bitrate_kbps: Some(8000),
            qp: None,
            max_size: None,
            codec: StreamCodec::Auto,
            video: vec![VideoFormat::H264],
            hdr: false,
            mode: StreamMode::Ipc(StreamFormat::Framed),
            ws_token: TokenSpec::None,
        })
    );

    assert_eq!(
        parse_stream_options(&[
            "focused",
            "fps=120",
            "qp=20",
            "max=1920x1080",
            "codec=vaapi",
            "ws=9001",
            "detach"
        ]),
        Ok(StreamOptions {
            target: None,
            output: None,
            cursor: true,
            fps: 120,
            bitrate_kbps: None,
            qp: Some(20),
            max_size: Some((1920, 1080)),
            codec: StreamCodec::Vaapi,
            video: vec![VideoFormat::H264],
            hdr: false,
            mode: StreamMode::WebSocket {
                bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9001),
                detach: true,
            },
            ws_token: TokenSpec::Auto,
        })
    );

    assert_eq!(
        parse_stream_options(&["7", "fps=0", "bitrate=15000", "codec=x264", "format=raw"]),
        Ok(StreamOptions {
            target: Some(7),
            output: None,
            cursor: true,
            fps: 0,
            bitrate_kbps: Some(15000),
            qp: None,
            max_size: None,
            codec: StreamCodec::X264,
            video: vec![VideoFormat::H264],
            hdr: false,
            mode: StreamMode::Ipc(StreamFormat::Raw),
            ws_token: TokenSpec::None,
        })
    );

    assert!(parse_stream_options(&[]).is_err());
    assert!(parse_stream_options(&["abc"]).is_err());
    assert!(parse_stream_options(&["1", "fps=300"]).is_err());
    assert!(parse_stream_options(&["1", "bitrate=50"]).is_err());
    assert!(parse_stream_options(&["1", "qp=60"]).is_err());
    assert!(parse_stream_options(&["1", "ws=9001", "format=raw"]).is_err());
    assert!(parse_stream_options(&["1", "detach"]).is_err());
    assert!(parse_stream_options(&["1", "bogus=1"]).is_err());
}

#[test]
fn output_size_preserves_aspect_and_is_even() {
    assert_eq!(compute_output_size((1920, 1080), None), (1920, 1080));
    assert_eq!(compute_output_size((1921, 1081), None), (1920, 1080));
    assert_eq!(compute_output_size((1, 1), None), (2, 2));
    assert_eq!(
        compute_output_size((3840, 2160), Some((1920, 1080))),
        (1920, 1080)
    );
    // Never enlarges smaller windows.
    assert_eq!(
        compute_output_size((1280, 720), Some((1920, 1080))),
        (1280, 720)
    );
    // Aspect-preserving clamp on portrait/wide windows.
    assert_eq!(
        compute_output_size((2560, 1080), Some((1280, 1080))),
        (1280, 540)
    );
}

#[test]
fn rfc6455_websocket_accept_vector() {
    assert_eq!(
        websocket_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

#[test]
fn annexb_header_cache_prepends_sps_and_pps_to_idr() {
    let sps = [0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1E];
    let pps = [0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80];
    let idr = [0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21];
    let pframe = [0, 0, 1, 0x41, 0x9A, 0x01];

    let mut combined_first = Vec::new();
    combined_first.extend_from_slice(&sps);
    combined_first.extend_from_slice(&pps);
    combined_first.extend_from_slice(&idr);

    let mut cache = HeaderCache::default();
    let (out1, key1) = cache.normalize(&combined_first, true);
    assert!(key1);
    assert_eq!(out1.as_ref(), combined_first.as_slice());

    // P-frame stays unmodified and is not marked keyframe.
    let (out_p, key_p) = cache.normalize(&pframe, false);
    assert!(!key_p);
    assert_eq!(out_p.as_ref(), &pframe);

    // Subsequent IDR missing SPS/PPS gets them prepended automatically.
    let (out2, key2) = cache.normalize(&idr, true);
    assert!(key2);
    let nals = annexb_nals(&out2);
    let types: Vec<u8> = nals.iter().map(|(t, _)| *t).collect();
    assert_eq!(types, vec![NAL_SPS, NAL_PPS, NAL_IDR]);
}

#[test]
fn ipc_header_layout_is_big_endian() {
    let hdr = encode_ipc_header(1234, FLAG_KEYFRAME, 1920, 1080, 987_654_321);
    assert_eq!(hdr.len(), IPC_HEADER_LEN);
    assert_eq!(u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]), 1234);
    assert_eq!(
        u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]),
        FLAG_KEYFRAME
    );
    assert_eq!(u16::from_be_bytes([hdr[8], hdr[9]]), 1920);
    assert_eq!(u16::from_be_bytes([hdr[10], hdr[11]]), 1080);
    assert_eq!(
        u64::from_be_bytes([
            hdr[12], hdr[13], hdr[14], hdr[15], hdr[16], hdr[17], hdr[18], hdr[19]
        ]),
        987_654_321
    );
}

fn read_ws_binary_frame(stream: &mut TcpStream) -> Vec<u8> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).expect("ws header");
    assert_eq!(hdr[0] & 0x0F, 0x2, "expected binary websocket opcode");
    let len_byte = hdr[1] & 0x7F;
    let len = if len_byte == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).expect("ws len16");
        u16::from_be_bytes(ext) as usize
    } else if len_byte == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext).expect("ws len64");
        u64::from_be_bytes(ext) as usize
    } else {
        len_byte as usize
    };
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).expect("ws payload");
    payload
}

#[test]
fn x264_encodes_annexb_and_streams_over_websocket() {
    let need_idr = Arc::new(AtomicBool::new(false));
    let need_idr_cb = Arc::clone(&need_idr);
    let mut hub = WsHub::bind(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        Arc::new(move || {
            need_idr_cb.store(true, Ordering::Release);
        }),
    )
    .expect("bind ws hub");
    let addr = hub.local_addr();

    let mut client = TcpStream::connect(addr).expect("connect ws client");
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client
        .write_all(
            format!(
                "GET / HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();

    // Read HTTP 101 response up to \r\n\r\n.
    let mut resp = Vec::new();
    let mut byte = [0u8; 1];
    while !resp.ends_with(b"\r\n\r\n") {
        client.read_exact(&mut byte).expect("handshake byte");
        resp.push(byte[0]);
    }
    let resp_str = String::from_utf8_lossy(&resp);
    assert!(resp_str.contains("101 Switching Protocols"));
    assert!(resp_str.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));

    // Wait briefly for the hub to register the client and request an IDR.
    for _ in 0..50 {
        if hub.client_count() == 1 && need_idr.load(Ordering::Acquire) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(hub.client_count(), 1);

    let (w, h) = (160, 120);
    let mut enc = Encoder::open_x264(w, h, w, h, 60, 800, 22).expect("open x264");
    let mut cache = HeaderCache::default();
    cache.seed_extradata(enc.extradata());

    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for px in rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&[30, 140, 220, 255]);
    }

    // Emit a P-frame BEFORE the keyframe to verify WsHub drops pre-keyframe deltas.
    let fake_p = Arc::new(EncodedAu {
        data: vec![0, 0, 0, 1, 0x41, 0x9A, 0x01],
        is_key: false,
        width: w as u16,
        height: h as u16,
        pts_us: 1,
    });
    hub.broadcast(&fake_p);

    // Encode a real IDR frame and broadcast it.
    enc.push_rgba(&rgba, w * 4, 16_666, true, &mut |data, is_key, pts| {
        let (norm, key) = cache.normalize(data, is_key);
        let au = Arc::new(EncodedAu {
            data: norm.into_owned(),
            is_key: key,
            width: w as u16,
            height: h as u16,
            pts_us: pts.max(0) as u64,
        });
        hub.broadcast(&au);
    })
    .expect("encode frame 1");

    // Encode a second real frame (delta).
    for px in rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&[200, 60, 40, 255]);
    }
    enc.push_rgba(&rgba, w * 4, 33_333, false, &mut |data, is_key, pts| {
        let (norm, key) = cache.normalize(data, is_key);
        let au = Arc::new(EncodedAu {
            data: norm.into_owned(),
            is_key: key,
            width: w as u16,
            height: h as u16,
            pts_us: pts.max(0) as u64,
        });
        hub.broadcast(&au);
    })
    .expect("encode frame 2");

    // Client's very first binary frame must contain SPS + PPS + IDR.
    let first = read_ws_binary_frame(&mut client);
    let types: Vec<u8> = annexb_nals(&first).into_iter().map(|(t, _)| t).collect();
    assert!(types.contains(&NAL_SPS), "missing SPS in {types:?}");
    assert!(types.contains(&NAL_PPS), "missing PPS in {types:?}");
    assert!(types.contains(&NAL_IDR), "missing IDR in {types:?}");

    // Second binary frame is the subsequent frame.
    let second = read_ws_binary_frame(&mut client);
    assert!(!annexb_nals(&second).is_empty());

    hub.stop();
}

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn upgrade_request(target: &str, extra_headers: &str) -> String {
    format!(
        "GET {target} HTTP/1.1\r\n\
         Host: localhost\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\
         {extra_headers}\r\n"
    )
}

#[test]
fn ws_streams_are_loopback_by_default_and_always_get_a_token() {
    let loopback = |port| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);

    // A bare port is loopback-only, and gets a token like every other ws= stream.
    let opts = parse_stream_options(&["1", "ws=9001"]).unwrap();
    assert_eq!(
        opts.mode,
        StreamMode::WebSocket {
            bind: loopback(9001),
            detach: false
        }
    );
    assert_eq!(opts.ws_token, TokenSpec::Auto);

    // Turning the token off has to be asked for, and works on loopback only.
    for spec in ["ws=9001", "ws=127.0.0.1:9001", "ws=[::1]:9001"] {
        let opts = parse_stream_options(&["1", spec, "token=none"]).unwrap();
        assert_eq!(opts.ws_token, TokenSpec::None, "{spec}");
    }
    for spec in ["ws=0.0.0.0:9001", "ws=192.168.1.5:9001", "ws=[::]:9001"] {
        assert!(
            parse_stream_options(&["1", spec, "token=none"]).is_err(),
            "{spec}"
        );
    }

    // Naming a non-loopback address is allowed, but only with a token (made if not given).
    for spec in ["ws=0.0.0.0:9001", "ws=192.168.1.5:9001", "ws=[::]:9001"] {
        let opts = parse_stream_options(&["1", spec]).unwrap();
        assert_eq!(opts.ws_token, TokenSpec::Auto, "{spec}");
    }
    let opts = parse_stream_options(&["1", "ws=0.0.0.0:9001", &format!("token={TOKEN}")]).unwrap();
    assert_eq!(opts.ws_token, TokenSpec::Fixed(TOKEN.to_string()));

    // `token=auto` also works on loopback, an explicit token never gets replaced.
    let opts = parse_stream_options(&["1", "ws=9001", "token=auto"]).unwrap();
    assert_eq!(opts.ws_token, TokenSpec::Auto);
}

#[test]
fn ws_token_option_is_validated() {
    assert!(
        parse_stream_options(&["1", "token=auto"]).is_err(),
        "token needs ws="
    );
    assert!(
        parse_stream_options(&["1", "token=none"]).is_err(),
        "token=none needs ws= too"
    );
    assert!(parse_stream_options(&["1", "ws=9001", "token=short"]).is_err());
    assert!(parse_stream_options(&["1", "ws=9001", &format!("token={TOKEN}x y")]).is_err());
    assert!(parse_stream_options(&["1", "ws=9001", "token=0123456789abcdef&evil=1"]).is_err());
    assert!(
        parse_stream_options(&["1", "ws=9001", &format!("token={}", "a".repeat(129))]).is_err()
    );
}

#[test]
fn random_tokens_are_long_hex_and_differ() {
    let (a, b) = (random_token().unwrap(), random_token().unwrap());
    assert_eq!(a.len(), 32);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
}

#[test]
fn handshake_request_checks() {
    let key = Ok("dGhlIHNhbXBsZSBub25jZQ==");

    // No token configured: a native client is let in.
    assert_eq!(
        check_handshake_request(&upgrade_request("/", ""), None),
        key
    );

    // A browser always sends Origin: refused, token or not.
    let browser = upgrade_request("/", "Origin: https://evil.example\r\n");
    assert_eq!(
        check_handshake_request(&browser, None),
        Err(Reject::Forbidden)
    );
    let browser = upgrade_request(
        &format!("/?token={TOKEN}"),
        "origin: https://evil.example\r\n",
    );
    assert_eq!(
        check_handshake_request(&browser, Some(TOKEN)),
        Err(Reject::Forbidden)
    );

    // Token required: none, wrong, and truncated are all refused.
    assert_eq!(
        check_handshake_request(&upgrade_request("/", ""), Some(TOKEN)),
        Err(Reject::Unauthorized)
    );
    assert_eq!(
        check_handshake_request(&upgrade_request("/?token=nope", ""), Some(TOKEN)),
        Err(Reject::Unauthorized)
    );
    assert_eq!(
        check_handshake_request(
            &upgrade_request(&format!("/?token={}", &TOKEN[..31]), ""),
            Some(TOKEN)
        ),
        Err(Reject::Unauthorized)
    );

    // Right token, in the query or as a bearer credential (scheme is case-insensitive).
    assert_eq!(
        check_handshake_request(
            &upgrade_request(&format!("/?token={TOKEN}"), ""),
            Some(TOKEN)
        ),
        key
    );
    assert_eq!(
        check_handshake_request(
            &upgrade_request("/?x=1", &format!("Authorization: bearer {TOKEN}\r\n")),
            Some(TOKEN)
        ),
        key
    );

    // Not a GET upgrade, or no key.
    assert_eq!(
        check_handshake_request("POST / HTTP/1.1\r\nSec-WebSocket-Key: x\r\n\r\n", None),
        Err(Reject::BadRequest)
    );
    assert_eq!(
        check_handshake_request("GET / HTTP/1.1\r\nHost: x\r\n\r\n", None),
        Err(Reject::BadRequest)
    );
}

fn read_http_status(stream: &mut TcpStream) -> String {
    let mut resp = Vec::new();
    let mut byte = [0u8; 1];
    while !resp.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).unwrap_or(0) == 0 {
            break;
        }
        resp.push(byte[0]);
    }
    String::from_utf8_lossy(&resp)
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

#[test]
fn ws_hub_enforces_token_origin_and_client_limit() {
    let policy = WsPolicy {
        token: Some(TOKEN.to_string()),
        max_clients: 1,
    };
    let mut hub = WsHub::bind_with(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        policy,
        Arc::new(|| {}),
    )
    .expect("bind ws hub");
    let addr = hub.local_addr();
    let connect = |request: String| {
        let mut c = TcpStream::connect(addr).expect("connect");
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        c.write_all(request.as_bytes()).unwrap();
        c
    };

    let mut no_token = connect(upgrade_request("/", ""));
    assert!(read_http_status(&mut no_token).contains("401"));

    let mut browser = connect(upgrade_request(
        &format!("/?token={TOKEN}"),
        "Origin: http://x\r\n",
    ));
    assert!(read_http_status(&mut browser).contains("403"));
    assert_eq!(hub.client_count(), 0);

    let mut ok = connect(upgrade_request(&format!("/?token={TOKEN}"), ""));
    assert!(read_http_status(&mut ok).contains("101"));
    for _ in 0..50 {
        if hub.client_count() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(hub.client_count(), 1);

    // The one slot is taken: the next, correctly authenticated, client is turned away.
    let mut second = connect(upgrade_request(&format!("/?token={TOKEN}"), ""));
    assert!(read_http_status(&mut second).contains("503"));

    hub.stop();
}

#[test]
fn ws_handshake_has_an_overall_deadline() {
    let mut hub = WsHub::bind(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        Arc::new(|| {}),
    )
    .expect("bind ws hub");
    let mut slow = TcpStream::connect(hub.local_addr()).expect("connect");
    slow.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    // Drip bytes of an unfinished request: each read succeeds, but the handshake as a whole
    // must still be cut off at the deadline, which closes the socket (read returns 0/error).
    let started = Instant::now();
    let mut closed = false;
    while started.elapsed() < Duration::from_secs(8) {
        if slow.write_all(b"G").is_err() {
            closed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
        let mut b = [0u8; 1];
        slow.set_nonblocking(true).unwrap();
        if matches!(slow.read(&mut b), Ok(0)) {
            closed = true;
            break;
        }
        slow.set_nonblocking(false).unwrap();
    }
    assert!(
        closed,
        "a trickling client must be dropped at the handshake deadline"
    );
    assert!(started.elapsed() < Duration::from_secs(8));
    hub.stop();
}

#[test]
fn auth_limiter_locks_a_peer_out_for_a_window_and_forgives_a_good_one() {
    use std::net::Ipv6Addr;

    let limiter = AuthLimiter::default();
    let t0 = Instant::now();
    let a = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20));
    let b = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 21));

    for _ in 0..4 {
        limiter.record_failure(a, t0);
    }
    assert!(
        !limiter.is_locked(a, t0),
        "four wrong tokens are still allowed"
    );
    limiter.record_failure(a, t0);
    assert!(limiter.is_locked(a, t0), "the fifth locks the peer out");
    assert!(!limiter.is_locked(b, t0), "another peer is not affected");

    // Locked for the rest of the minute, free after it.
    assert!(limiter.is_locked(a, t0 + Duration::from_secs(59)));
    assert!(!limiter.is_locked(a, t0 + Duration::from_secs(60)));
    // And its count starts again after the window rather than carrying over.
    limiter.record_failure(a, t0 + Duration::from_secs(61));
    assert!(!limiter.is_locked(a, t0 + Duration::from_secs(61)));

    // A right token wipes the slate.
    for _ in 0..4 {
        limiter.record_failure(b, t0);
    }
    limiter.clear(b);
    limiter.record_failure(b, t0);
    assert!(!limiter.is_locked(b, t0));

    // IPv6: one /64 is one peer, an IPv4-mapped address is its IPv4 self.
    let v6 = |last: u16| IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, last));
    for i in 0..5 {
        limiter.record_failure(v6(i + 1), t0);
    }
    assert!(limiter.is_locked(v6(0xffff), t0), "same /64");
    assert!(!limiter.is_locked(
        IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 3, 0, 0, 0, 1)),
        t0
    ));
    let c = Ipv4Addr::new(10, 0, 0, 5);
    for _ in 0..5 {
        limiter.record_failure(IpAddr::V4(c), t0);
    }
    assert!(limiter.is_locked(IpAddr::V6(c.to_ipv6_mapped()), t0));
}

#[test]
fn auth_limiter_memory_is_bounded() {
    let limiter = AuthLimiter::default();
    let t0 = Instant::now();
    // Far more peers than it keeps: must not grow without bound or panic, and the newest peer
    // must still be counted.
    for i in 0..5000u32 {
        let ip = IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + i));
        limiter.record_failure(ip, t0 + Duration::from_millis(u64::from(i)));
    }
    let newest = IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + 4999));
    for _ in 0..4 {
        limiter.record_failure(newest, t0 + Duration::from_secs(10));
    }
    assert!(limiter.is_locked(newest, t0 + Duration::from_secs(10)));
}

#[test]
fn ws_hub_locks_out_a_peer_that_guesses_the_token() {
    let policy = WsPolicy {
        token: Some(TOKEN.to_string()),
        max_clients: 2,
    };
    let mut hub = WsHub::bind_with(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        policy,
        Arc::new(|| {}),
    )
    .expect("bind ws hub");
    let addr = hub.local_addr();
    let connect = |request: String| {
        let mut c = TcpStream::connect(addr).expect("connect");
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        c.write_all(request.as_bytes()).unwrap();
        c
    };

    for guess in 0..5 {
        let mut c = connect(upgrade_request(&format!("/?token=wrong{guess}"), ""));
        assert!(read_http_status(&mut c).contains("401"), "guess {guess}");
    }
    // Now even the right token is turned away, until the window is over.
    let mut locked = connect(upgrade_request(&format!("/?token={TOKEN}"), ""));
    assert!(read_http_status(&mut locked).contains("429"));
    assert_eq!(hub.client_count(), 0);

    hub.stop();
}

#[test]
fn ws_hub_without_a_token_never_locks_anyone_out() {
    let mut hub = WsHub::bind(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        Arc::new(|| {}),
    )
    .expect("bind ws hub");
    let addr = hub.local_addr();
    // Malformed requests are not token guesses, so they never add up to a lockout.
    for _ in 0..8 {
        let mut c = TcpStream::connect(addr).expect("connect");
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        c.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        assert!(read_http_status(&mut c).contains("400"));
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut ok = TcpStream::connect(addr).expect("connect");
    ok.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    ok.write_all(upgrade_request("/", "").as_bytes()).unwrap();
    assert!(read_http_status(&mut ok).contains("101"));
    hub.stop();
}

#[test]
fn handshake_parser_survives_hostile_input() {
    // Odd but well-formed-ish requests have a definite answer.
    let key = Ok("dGhlIHNhbXBsZSBub25jZQ==");
    for (request, token, want) in [
        // No colon in a header line: skipped, the key is still found.
        (
            "GET / HTTP/1.1\r\nnonsense\r\nSec-WebSocket-Key: k\r\n\r\n".to_string(),
            None,
            Ok("k"),
        ),
        // Empty Origin is still an Origin.
        (
            upgrade_request("/", "Origin:\r\n"),
            Some(TOKEN),
            Err(Reject::Forbidden),
        ),
        // Bearer with no credential, and a scheme that is not Bearer.
        (
            upgrade_request("/", "Authorization: Bearer\r\n"),
            Some(TOKEN),
            Err(Reject::Unauthorized),
        ),
        (
            upgrade_request("/", &format!("Authorization: Basic {TOKEN}\r\n")),
            Some(TOKEN),
            Err(Reject::Unauthorized),
        ),
        // `token=` repeated: the first value is the one that counts.
        (
            upgrade_request(&format!("/?token=bad&token={TOKEN}"), ""),
            Some(TOKEN),
            Err(Reject::Unauthorized),
        ),
        (
            upgrade_request(&format!("/?token={TOKEN}&token=bad"), ""),
            Some(TOKEN),
            key,
        ),
        // A token only counts as a query value, not as part of another name.
        (
            upgrade_request(&format!("/?xtoken={TOKEN}"), ""),
            Some(TOKEN),
            Err(Reject::Unauthorized),
        ),
        // Empty request, request line only.
        (String::new(), None, Err(Reject::BadRequest)),
        ("GET".to_string(), None, Err(Reject::BadRequest)),
    ] {
        assert_eq!(
            check_handshake_request(&request, token),
            want,
            "{request:?}"
        );
    }

    // A pile of pseudo-random text (and text that looks like HTTP) must never panic, and
    // must never be let in without the token.
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let words = [
        "GET",
        " ",
        "/",
        "?",
        "token=",
        "&",
        "Origin",
        ":",
        "\r\n",
        "\r\n\r\n",
        "Sec-WebSocket-Key",
        "Authorization",
        "Bearer",
        "é",
        "\u{0}",
        "=",
        TOKEN,
    ];
    for _ in 0..20_000 {
        let mut text = String::new();
        for _ in 0..(next() % 24) {
            text.push_str(words[(next() % words.len() as u64) as usize]);
        }
        let verdict = check_handshake_request(&text, Some(TOKEN));
        if verdict.is_ok() {
            assert!(text.contains(TOKEN), "let in without the token: {text:?}");
        }
    }
}

#[test]
fn ws_hub_drops_oversized_and_binary_garbage_requests() {
    let mut hub = WsHub::bind(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        Arc::new(|| {}),
    )
    .expect("bind ws hub");
    let addr = hub.local_addr();

    // A header that never ends is cut off at the size cap.
    let mut big = TcpStream::connect(addr).expect("connect");
    big.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    big.write_all(&vec![b'A'; 20_000]).ok();
    let mut buf = [0u8; 64];
    assert!(
        matches!(big.read(&mut buf), Ok(0) | Err(_)),
        "an endless header must be closed without a reply"
    );

    // Bytes that are not text at all do not crash the server, and it keeps serving.
    let mut junk = TcpStream::connect(addr).expect("connect");
    junk.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    junk.write_all(&[0xff, 0xfe, 0x00, 0x80, b'\r', b'\n', b'\r', b'\n'])
        .unwrap();
    assert!(read_http_status(&mut junk).contains("400"));

    let mut ok = TcpStream::connect(addr).expect("connect");
    ok.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    ok.write_all(upgrade_request("/", "").as_bytes()).unwrap();
    assert!(read_http_status(&mut ok).contains("101"));

    hub.stop();
}

/// Connect to `hub` as a streaming client that has passed the handshake.
fn ws_client(hub: &WsHub) -> TcpStream {
    let mut c = TcpStream::connect(hub.local_addr()).expect("connect");
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    c.write_all(upgrade_request("/", "").as_bytes()).unwrap();
    assert!(read_http_status(&mut c).contains("101"));
    c
}

fn test_au(is_key: bool) -> Arc<EncodedAu> {
    Arc::new(EncodedAu {
        data: vec![0, 0, 0, 1, 0x65, 1, 2, 3],
        is_key,
        width: 16,
        height: 16,
        pts_us: 0,
    })
}

#[test]
fn ws_slow_client_frame_does_not_stall_broadcast_and_is_dropped() {
    let mut hub = WsHub::bind(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        Arc::new(|| {}),
    )
    .expect("bind ws hub");
    let mut slow = ws_client(&hub);

    // A masked binary frame that announces 64 KiB, then one byte every 100 ms. Every `read`
    // would succeed within its timeout, so only an overall frame deadline can end this.
    slow.write_all(&[0x82, 0x80 | 126, 0xFF, 0xFF, 1, 2, 3, 4])
        .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let dripper = {
        let stop = Arc::clone(&stop);
        let mut slow = slow.try_clone().unwrap();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if slow.write_all(&[0]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };

    // The encoder thread calls `broadcast` for every frame: it must never wait on that client.
    let started = Instant::now();
    let mut worst = Duration::ZERO;
    while started.elapsed() < Duration::from_millis(2500) {
        let t = Instant::now();
        hub.broadcast(&test_au(true));
        worst = worst.max(t.elapsed());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        worst < Duration::from_millis(250),
        "broadcast blocked for {worst:?} behind a client that was still sending a frame"
    );

    // The trickling client is cut off at the frame deadline, which closes the socket.
    slow.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = [0u8; 4096];
    let mut closed = false;
    while started.elapsed() < Duration::from_secs(6) {
        match slow.read(&mut buf) {
            Ok(0) | Err(_) => {
                closed = true;
                break;
            }
            Ok(_) => {} // video or the close frame
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = dripper.join();
    assert!(closed, "a client trickling one frame must be dropped");
    hub.stop();
}

#[test]
fn ws_control_frames_over_125_bytes_are_a_protocol_error() {
    let mut hub = WsHub::bind(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        Arc::new(|| {}),
    )
    .expect("bind ws hub");

    // A ping that announces 126 bytes is refused (RFC 6455 section 5.5) and the client dropped.
    let mut bad = ws_client(&hub);
    let mut frame = vec![0x89, 0x80 | 126, 0, 126, 1, 2, 3, 4];
    frame.extend(std::iter::repeat(0u8).take(126));
    bad.write_all(&frame).unwrap();
    let mut buf = [0u8; 64];
    let mut closed = false;
    for _ in 0..8 {
        match bad.read(&mut buf) {
            Ok(0) | Err(_) => {
                closed = true;
                break;
            }
            Ok(_) => {}
        }
    }
    assert!(closed, "an oversized ping must close the connection");

    // A ping of exactly 125 bytes is still answered with a pong carrying the same payload.
    let mut good = ws_client(&hub);
    let mut frame = vec![0x89, 0x80 | 125, 1, 2, 3, 4];
    frame.extend((0..125u8).map(|i| i ^ [1, 2, 3, 4][(i % 4) as usize]));
    good.write_all(&frame).unwrap();
    let mut hdr = [0u8; 2];
    good.read_exact(&mut hdr).unwrap();
    assert_eq!(hdr, [0x8A, 125], "expected a pong of 125 bytes");
    let mut payload = [0u8; 125];
    good.read_exact(&mut payload).unwrap();
    assert!(payload.iter().enumerate().all(|(i, &b)| b == i as u8));

    hub.stop();
}

#[test]
fn the_words_of_a_running_stream() {
    assert_eq!(parse_stream_word(b"idr"), Some(StreamWord::Keyframe));
    assert_eq!(
        parse_stream_word(b"bitrate 2500"),
        Some(StreamWord::Bitrate(2500))
    );
    for line in [
        "",
        "bitrate",
        "bitrate 5",
        "bitrate x",
        "bitrate 2500 1",
        "\u{fffd}",
    ] {
        assert_eq!(parse_stream_word(line.as_bytes()), None, "{line:?}");
    }
}

#[test]
fn a_running_encoder_takes_another_bitrate() {
    let (w, h) = (320, 240);
    let Ok(mut enc) = Encoder::open_x264(w, h, w, h, 60, 6000, 22) else {
        return; // built without FFmpeg
    };
    let mut seed = 1u32;
    let mut run = |enc: &mut Encoder, from: i64| {
        let (mut bytes, mut keys) = (0, 0);
        for n in from..from + 60 {
            let rgba: Vec<u8> = (0..w * h * 4)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    (seed >> 16) as u8
                })
                .collect();
            enc.push_rgba(&rgba, w * 4, n * 16_667, false, &mut |data, key, _| {
                bytes += data.len();
                keys += usize::from(key);
            })
            .unwrap();
        }
        (bytes, keys)
    };
    let (before, _) = run(&mut enc, 0);
    enc.set_bitrate(1500).unwrap();
    let (after, keys) = run(&mut enc, 60);
    assert!(after * 2 < before, "{after} bytes after {before}");
    assert_eq!(keys, 0, "the picture goes on without a keyframe");
    assert!(enc.set_bitrate(0).is_err());
}

#[test]
fn the_client_names_what_it_decodes() {
    let video = |words: &[&str]| parse_stream_options(words).map(|opts| opts.video);
    assert_eq!(video(&["1"]), Ok(vec![VideoFormat::H264]));
    assert_eq!(
        video(&["1", "video=av1,hevc,av1,h264"]),
        Ok(vec![VideoFormat::Av1, VideoFormat::Hevc, VideoFormat::H264])
    );
    for wrong in ["video=", "video=vp9", "video=hevc,"] {
        assert!(video(&["1", wrong]).is_err(), "{wrong}");
    }
    assert!(video(&["1", "video=hevc", "codec=x264"]).is_err());
    let hdr = |word: &str| parse_stream_options(&["1", word]).map(|opts| opts.hdr);
    assert_eq!(hdr("fps=60"), Ok(false));
    assert_eq!(hdr("hdr=on"), Ok(true));
    assert_eq!(hdr("hdr=off"), Ok(false));
    assert!(hdr("hdr=10").is_err());
}

#[test]
fn hevc_keyframes_carry_their_headers() {
    let nal = |kind: u8, body: &[u8]| [&[0, 0, 0, 1, kind << 1, 1], body].concat();
    let (vps, sps, pps) = (nal(32, &[7]), nal(33, &[8]), nal(34, &[9]));
    let (idr, delta) = (nal(19, &[1, 2]), nal(1, &[3]));
    let mut cache = HeaderCache::new(VideoFormat::Hevc);

    let whole = [&vps[..], &sps, &pps, &idr].concat();
    assert_eq!(cache.normalize(&whole, false), (whole.clone().into(), true));
    assert_eq!(
        cache.normalize(&delta, false),
        (delta.clone().into(), false)
    );
    // What is missing comes back, in order.
    assert_eq!(cache.normalize(&idr, false), (whole.clone().into(), true));
}

#[test]
fn av1_keyframes_carry_their_sequence_header() {
    let obu = |kind: u8, body: &[u8]| [&[kind << 3 | 2, body.len() as u8], body].concat();
    let (delimiter, sequence, frame) = (obu(2, &[]), obu(1, &[5, 6]), obu(6, &[1, 2, 3]));
    let mut cache = HeaderCache::new(VideoFormat::Av1);

    let whole = [&delimiter[..], &sequence, &frame].concat();
    assert_eq!(cache.normalize(&whole, true), (whole.clone().into(), true));
    let bare = [&delimiter[..], &frame].concat();
    assert_eq!(cache.normalize(&bare, false), (bare.clone().into(), false));
    assert_eq!(cache.normalize(&bare, true), (whole.into(), true));
    // Cut short: passed on as it is.
    assert_eq!(cache.normalize(&[0x32, 0x90], false).0, vec![0x32, 0x90]);

    let mut seeded = HeaderCache::new(VideoFormat::Av1);
    seeded.seed_extradata(&[&[0x81, 0, 0, 0], &sequence[..]].concat());
    let first = [&sequence[..], &frame].concat();
    assert_eq!(seeded.normalize(&frame, true), (first.into(), true));
}

#[test]
fn a_stream_takes_frames_that_come_a_little_early() {
    // what `service_one_window_stream` does with frames that come at `times`, in ms
    let taken = |fps: u32, times: &[f64]| {
        let start = Instant::now();
        let step = Duration::from_secs(1) / fps;
        let mut last = start;
        times
            .iter()
            .filter(|ms| {
                let now = start + Duration::from_secs_f64(*ms / 1000.0);
                let take = now >= last + step - step / 4;
                if take {
                    last = capture_turn(last, now, fps);
                }
                take
            })
            .count()
    };
    let wobbly = |hz: f64| -> Vec<f64> {
        (1..=600)
            .map(|n| f64::from(n) * 1000.0 / hz + [0.0, 1.5, -1.5, 0.7, -0.4][n as usize % 5])
            .collect()
    };
    assert_eq!(taken(60, &wobbly(60.0)), 600);
    assert_eq!(taken(120, &wobbly(120.0)), 600);
    // twice too many: half of them
    assert!((295..=305).contains(&taken(60, &wobbly(120.0))));
    assert!((355..=370).contains(&taken(60, &wobbly(100.0))));
    // after a pause it goes on from there, without a burst
    let paused = Instant::now();
    let now = paused + Duration::from_secs(5);
    assert_eq!(capture_turn(paused, now, 60), now);
}
