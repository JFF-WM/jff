//! Tests for `jff_wm::feature::window_stream`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use jff_wm::feature::window_stream::ffi::Encoder;
use jff_wm::feature::window_stream::h264::{
    annexb_nals, encode_ipc_header, EncodedAu, HeaderCache, FLAG_KEYFRAME, IPC_HEADER_LEN, NAL_IDR,
    NAL_PPS, NAL_SPS,
};
use jff_wm::feature::window_stream::ws::{
    check_handshake_request, random_token, websocket_accept_key, Reject, WsHub, WsPolicy,
};
use jff_wm::feature::window_stream::{
    compute_output_size, parse_stream_options, StreamCodec, StreamFormat, StreamMode,
    StreamOptions, TokenSpec,
};

#[test]
fn stream_options_parse_defaults_and_variants() {
    assert_eq!(
        parse_stream_options(&["42"]),
        Ok(StreamOptions {
            target: Some(42),
            fps: 60,
            bitrate_kbps: Some(8000),
            qp: None,
            max_size: None,
            codec: StreamCodec::Auto,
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
            fps: 120,
            bitrate_kbps: None,
            qp: Some(20),
            max_size: Some((1920, 1080)),
            codec: StreamCodec::Vaapi,
            mode: StreamMode::WebSocket {
                bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9001),
                detach: true,
            },
            ws_token: TokenSpec::None,
        })
    );

    assert_eq!(
        parse_stream_options(&["7", "fps=0", "bitrate=15000", "codec=x264", "format=raw"]),
        Ok(StreamOptions {
            target: Some(7),
            fps: 0,
            bitrate_kbps: Some(15000),
            qp: None,
            max_size: None,
            codec: StreamCodec::X264,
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
fn ws_address_defaults_to_loopback_and_remote_binds_get_a_token() {
    let loopback = |port| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);

    // A bare port is loopback-only and needs no token.
    let opts = parse_stream_options(&["1", "ws=9001"]).unwrap();
    assert_eq!(
        opts.mode,
        StreamMode::WebSocket {
            bind: loopback(9001),
            detach: false
        }
    );
    assert_eq!(opts.ws_token, TokenSpec::None);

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
    let started = std::time::Instant::now();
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
