//! The real transport: the wiring around the policy, and the caps that bound a
//! body.
//!
//! The tests here open sockets on `127.0.0.1` and drive the real `reqwest`
//! transport against them. That is a local listener and not a network - nothing
//! leaves the machine - and it exists because a suite that only ever proved
//! things about a double proved nothing about the transport that ships. Every
//! line of wiring in `ReqwestTransport` is deletable with a green suite until one
//! of these tests is written, and each one is placed so that deleting its line
//! reddens it. The mode arms are covered the same way: `on` is the environment
//! proxy test, and `proxy` is the one test with a real proxy listener *and* a
//! real target listener, so "the proxy was obeyed" and "the target was not
//! dialled" are the same assertion.
//!
//! The rest of the file bounds the body: the cap is applied while the bytes
//! arrive, a declared length over the cap is refused before a byte is read and
//! before a file is created, and the partial body of an oversized response is
//! named rather than deleted.

#[path = "support/transport.rs"]
pub mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use replen_base::replen_net::{Client, NetError, NetworkMode, Request};
use replen_base::replen_testkit::TempDir;

use support::{
    CapturingLog, Reply, ScriptedResolver, ScriptedTransport, http_for, loopback_ip_policy,
    loopback_policy, sa, scripted_client,
};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// The answer the local listener serves, in full.
const SERVED: &str = "{\"hello\":\"listener\"}";

/// Read one request head from a socket, up to the blank line that ends it.
fn read_head(socket: &mut std::net::TcpStream) -> std::io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while socket.read(&mut byte)? == 1 {
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// A listener on loopback that answers one request with `body`.
///
/// Returns the port it is on and the thread that served it, so a test can assert
/// both what arrived and that the hop was made at all.
fn serve_once(
    body: &'static str,
) -> std::io::Result<(u16, std::thread::JoinHandle<std::io::Result<()>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept()?;
        let _ = read_head(&mut socket)?;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes())?;
        socket.flush()?;
        Ok(())
    });
    Ok((port, handle))
}

/// A listener on loopback that answers one request as a proxy would, returning
/// the request head it was asked for.
///
/// A proxy is asked in absolute form - `GET http://host:port/path HTTP/1.1` -
/// so the head is what says whether the request was handed over or dialled
/// straight at the target.
fn serve_proxy_once() -> std::io::Result<(u16, std::thread::JoinHandle<std::io::Result<String>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept()?;
        let head = read_head(&mut socket)?;
        let body = "through the proxy";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes())?;
        socket.flush()?;
        Ok(head)
    });
    Ok((port, handle))
}

#[test]
fn a_local_listener_is_fetched_and_the_body_lands_in_an_artifact() -> Fallible {
    let dir = TempDir::new("net-loopback")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let port = address.port();
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut socket, _) = listener.accept()?;
        // Read the request head, then answer it. Nothing is parsed: the test is
        // about what the client does with a real response, not about the
        // server.
        let mut request = [0u8; 1024];
        let _ = socket.read(&mut request)?;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{SERVED}",
            SERVED.len()
        );
        socket.write_all(response.as_bytes())?;
        socket.flush()?;
        Ok(())
    });

    let client = Client::new(loopback_policy(port), NetworkMode::On, dir.path())?
        .with_ip_policy(loopback_ip_policy())
        .with_log(Arc::new(CapturingLog::new()));
    let url = format!("http://127.0.0.1:{port}/hello");
    let answer = client.send(&Request::get(&url));
    let response = answer?;
    assert_eq!(response.status(), 200);
    assert!(response.is_success());
    assert_eq!(response.body().len(), SERVED.len() as u64);
    assert_eq!(
        std::fs::read_to_string(response.body().path())?,
        SERVED,
        "the body is the file the response names"
    );
    server
        .join()
        .map_err(|_| "the listener thread panicked")??;
    Ok(())
}

#[test]
fn a_body_that_stalls_past_the_deadline_is_a_timeout_not_an_artifact() -> Fallible {
    let dir = TempDir::new("net-body-timeout")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut socket, _) = listener.accept()?;
        let _ = read_head(&mut socket)?;
        socket.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial",
        )?;
        socket.flush()?;
        std::thread::sleep(Duration::from_millis(600));
        Ok(())
    });
    let policy = loopback_policy(port).with_deadline(Duration::from_millis(200));
    let client =
        Client::new(policy, NetworkMode::On, dir.path())?.with_ip_policy(loopback_ip_policy());
    let refused = client
        .send(&Request::get(&format!("http://127.0.0.1:{port}/slow")))
        .err();
    assert!(
        matches!(refused, Some(NetError::Timeout { .. })),
        "expected a deadline refusal, got {refused:?}"
    );
    server
        .join()
        .map_err(|_| "the listener thread panicked")??;
    Ok(())
}

#[test]
fn a_body_over_the_cap_is_refused_and_the_partial_file_is_named() -> Fallible {
    let dir = TempDir::new("net-cap-body")?;
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Status {
        status: 200,
        headers: Vec::new(),
        body: vec![b'x'; 4096],
    }));
    let log = Arc::new(CapturingLog::new());
    let policy = support::https_for(&["docs.example.com"]).with_max_response_bytes(1024);
    let client = scripted_client(
        policy,
        Arc::new(
            ScriptedResolver::new().answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)]),
        ),
        transport,
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/big"))
        .err();
    let path = match refused {
        Some(NetError::ResponseTooLarge {
            limit: 1024,
            read,
            ref path,
            ..
        }) => {
            assert!(read > 1024, "the refusal says how far it got: {read}");
            path.clone()
        }
        other => return Err(format!("expected a size refusal, got {other:?}").into()),
    };
    assert!(
        path.exists(),
        "the partial body is kept and named rather than deleted"
    );
    assert!(
        std::fs::metadata(&path)?.len() <= 4096,
        "the partial file is bounded by what was read"
    );
    Ok(())
}

#[test]
fn a_declared_length_over_the_cap_is_refused_before_a_byte_is_read() -> Fallible {
    let dir = TempDir::new("net-cap-declared")?;
    let reads = Arc::new(AtomicU64::new(0));
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Counted {
        status: 200,
        headers: vec![("content-length".to_owned(), "1048576".to_owned())],
        body: vec![b'x'; 16],
        reads: Arc::clone(&reads),
    }));
    let log = Arc::new(CapturingLog::new());
    let policy = support::https_for(&["docs.example.com"]).with_max_response_bytes(1024);
    let client = scripted_client(
        policy,
        Arc::new(
            ScriptedResolver::new().answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)]),
        ),
        transport,
        log,
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/big"))
        .err();
    match refused {
        Some(NetError::ResponseTooLarge {
            read: 0, ref path, ..
        }) => {
            assert!(
                !path.exists(),
                "a body refused on its declared length leaves no file behind: {}",
                path.display()
            );
        }
        other => return Err(format!("expected a declared-length refusal, got {other:?}").into()),
    }
    assert_eq!(
        reads.load(Ordering::Relaxed),
        0,
        "a declared length over the cap is refused without reading the body"
    );
    Ok(())
}

#[test]
fn a_head_is_not_refused_on_a_length_no_body_would_honour() -> Fallible {
    let dir = TempDir::new("net-cap-head")?;
    // A `HEAD` declares the length the `GET` would have had and carries no body,
    // so the cap cannot be what refuses it: there is nothing to read and nothing
    // to write.
    let reads = Arc::new(AtomicU64::new(0));
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Counted {
        status: 200,
        headers: vec![("content-length".to_owned(), "1048576".to_owned())],
        body: Vec::new(),
        reads: Arc::clone(&reads),
    }));
    let client = scripted_client(
        support::https_for(&["docs.example.com"]).with_max_response_bytes(1024),
        Arc::new(
            ScriptedResolver::new().answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)]),
        ),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?;
    let response = client.send(&Request::new(
        replen_base::replen_net::Method::Head,
        "https://docs.example.com/big",
    ))?;
    assert_eq!(response.status(), 200);
    assert!(response.body().is_empty());
    Ok(())
}

#[test]
fn an_empty_body_is_an_empty_artifact() -> Fallible {
    let dir = TempDir::new("net-cap-empty")?;
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::Status {
        status: 204,
        headers: Vec::new(),
        body: Vec::new(),
    }));
    let client = scripted_client(
        support::https_for(&["docs.example.com"]),
        Arc::new(
            ScriptedResolver::new().answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)]),
        ),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?;
    let response = client.send(&Request::get("https://docs.example.com/empty"))?;
    assert_eq!(response.status(), 204);
    assert!(response.body().is_empty());
    assert_eq!(response.body().len(), 0);
    assert!(response.body().path().exists());
    Ok(())
}

#[test]
fn a_planted_body_link_is_replaced_and_its_target_is_untouched() -> Fallible {
    // The body directory lives in a session directory a cell's `bash()` can
    // write, and `next_artifact` starts at `body-0` on every run. A link left
    // at that name made `fs::write` append a provider's answer to the target;
    // the create now drops the entry and opens `O_EXCL | O_NOFOLLOW` through
    // the pinned directory.
    let dir = TempDir::new("net-body-link")?;
    let outside = TempDir::new("net-body-link-victim")?;
    let victim = outside.join("victim.txt");
    let content = b"a victim the body writer must not reach\n";
    std::fs::write(&victim, content)?;
    let planted = dir.path().join("body-0.bin");
    std::os::unix::fs::symlink(&victim, &planted)?;

    let transport = Arc::new(ScriptedTransport::new().reply(Reply::ok("the provider's answer")));
    let client = scripted_client(
        support::https_for(&["docs.example.com"]),
        Arc::new(
            ScriptedResolver::new().answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)]),
        ),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?;
    let response = client.send(&Request::get("https://docs.example.com/answer"))?;
    assert_eq!(
        std::fs::read(&victim)?,
        content,
        "the body writer followed the planted link"
    );
    let metadata = std::fs::symlink_metadata(&planted)?;
    assert!(
        metadata.file_type().is_file(),
        "the body name is still a link: {metadata:?}"
    );
    assert_eq!(std::fs::read(&planted)?, b"the provider's answer");
    assert_eq!(response.body().path(), planted.as_path());
    Ok(())
}

#[test]
fn a_body_lands_in_the_pinned_directory_after_the_name_is_re_aimed() -> Fallible {
    // The session walk pins the body directory, but a cell can rename it and
    // leave a symlink at the old name after the pin. A writer that resolves
    // `self.artifacts` again would create through the link; the anchored path
    // re-enters the descriptor, so the body lands in the inode the client
    // opened.
    let dir = TempDir::new("net-body-renamed")?;
    let artifacts = dir.path().join("http");
    std::fs::create_dir(&artifacts)?;
    let decoy = dir.path().join("decoy");
    std::fs::create_dir(&decoy)?;
    std::fs::write(decoy.join("victim.txt"), b"a decoy\n")?;

    let transport = Arc::new(ScriptedTransport::new().reply(Reply::ok("pinned body")));
    let client = scripted_client(
        support::https_for(&["docs.example.com"]),
        Arc::new(
            ScriptedResolver::new().answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)]),
        ),
        transport,
        Arc::new(CapturingLog::new()),
        &artifacts,
    )?;
    let moved = dir.path().join("http-moved");
    std::fs::rename(&artifacts, &moved)?;
    std::os::unix::fs::symlink(&decoy, &artifacts)?;

    let response = client.send(&Request::get("https://docs.example.com/answer"))?;
    assert_eq!(std::fs::read(moved.join("body-0.bin"))?, b"pinned body");
    assert!(
        !decoy.join("body-0.bin").exists(),
        "the body was created through the re-aimed name"
    );
    assert_eq!(std::fs::read(decoy.join("victim.txt"))?, b"a decoy\n");
    let body = artifacts.join("body-0.bin");
    assert_eq!(response.body().path(), body.as_path());
    Ok(())
}

#[test]
fn a_directory_at_a_body_name_is_refused() -> Fallible {
    // The body name is cleared with `unlink`, and a directory is the one entry
    // it cannot drop. The refusal names the artifact, not the walk, and the
    // directory is left where it was: replacing a tree with a file is not this
    // writer's decision.
    let dir = TempDir::new("net-body-directory")?;
    let occupied = dir.path().join("body-0.bin");
    std::fs::create_dir(&occupied)?;
    let transport = Arc::new(ScriptedTransport::new().reply(Reply::ok("a body")));
    let client = scripted_client(
        support::https_for(&["docs.example.com"]),
        Arc::new(
            ScriptedResolver::new().answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)]),
        ),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/answer"))
        .err();
    let Some(NetError::Artifact { path, message }) = refused else {
        return Err(format!("expected an artifact refusal, got {refused:?}").into());
    };
    assert_eq!(path, occupied);
    assert!(
        message.contains("Is a directory") || message.contains("directory"),
        "the refusal must say the name is a directory: {message}"
    );
    assert!(
        occupied.is_dir(),
        "the writer replaced a directory with a file"
    );
    assert!(
        std::fs::read_dir(&occupied)?.next().is_none(),
        "the writer put a file inside the directory at the body name"
    );
    Ok(())
}

#[test]
fn a_symlinked_body_directory_is_refused() -> Fallible {
    // The directory itself is a name too. A plain path is opened
    // `O_NOFOLLOW`, so a link planted at it is refused before a client exists;
    // only a descriptor re-entry (the shape `replen-cli` passes) is trusted as a
    // pin, and that is a symlink by construction.
    let dir = TempDir::new("net-body-dir-link")?;
    let decoy = TempDir::new("net-body-dir-link-target")?;
    let link = dir.path().join("http");
    std::os::unix::fs::symlink(decoy.path(), &link)?;
    let refused = Client::new(
        support::https_for(&["docs.example.com"]),
        NetworkMode::Off,
        &link,
    )
    .err();
    let Some(NetError::Artifact { path, .. }) = refused else {
        return Err(format!("expected an artifact refusal, got {refused:?}").into());
    };
    assert_eq!(path, link);
    assert!(
        std::fs::read_dir(decoy.path())?.next().is_none(),
        "the client created through the link"
    );
    Ok(())
}

#[test]
fn a_proc_self_fd_path_with_an_extra_component_is_not_a_reentry() -> Fallible {
    // The exemption is one path, `/proc/self/fd/<digits>`, not a string
    // prefix. `.../<fd>/http` names a child of the descriptor, so the final
    // component is a plain name and gets `O_NOFOLLOW`: the link the test
    // planted there must be refused rather than adopted.
    let target = TempDir::new("net-reentry-extra-target")?;
    let anchor = TempDir::new("net-reentry-extra-anchor")?;
    std::os::unix::fs::symlink(target.path(), anchor.path().join("http"))?;
    let handle = std::fs::File::open(anchor.path())?;
    let path = PathBuf::from(format!("/proc/self/fd/{}/http", handle.as_raw_fd()));
    let refused = Client::new(
        support::https_for(&["docs.example.com"]),
        NetworkMode::Off,
        &path,
    )
    .err();
    assert!(
        matches!(refused, Some(NetError::Artifact { .. })),
        "{refused:?}"
    );
    assert!(
        std::fs::read_dir(target.path())?.next().is_none(),
        "the client created through the descriptor's child name"
    );
    Ok(())
}

#[test]
fn an_exact_proc_self_fd_directory_is_a_reentry() -> Fallible {
    // The positive half: the exact path the CLI hands is a descriptor
    // re-entry and opens, even though `/proc/self/fd/<n>` is a symlink by
    // construction.
    let directory = TempDir::new("net-reentry-exact")?;
    let handle = std::fs::File::open(directory.path())?;
    let path = PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()));
    let client = Client::new(
        support::https_for(&["docs.example.com"]),
        NetworkMode::Off,
        &path,
    )?;
    drop(client);
    Ok(())
}

#[test]
fn a_proc_self_fd_parent_component_is_refused() -> Fallible {
    // `/proc/self/fd/../etc` starts with the same bytes as the exemption and
    // names `/proc/self/etc`. It is a plain path, and this crate cannot make a
    // body directory there; the refusal is the artifact's, not an adopted
    // tree.
    let refused = Client::new(
        support::https_for(&["docs.example.com"]),
        NetworkMode::Off,
        "/proc/self/fd/../etc",
    )
    .err();
    assert!(
        matches!(refused, Some(NetError::Artifact { .. })),
        "{refused:?}"
    );
    Ok(())
}

#[test]
fn a_transport_failure_is_reported_as_one() -> Fallible {
    let dir = TempDir::new("net-cap-failure")?;
    let transport = Arc::new(
        ScriptedTransport::new().reply(Reply::Failure(NetError::Transport {
            host: "docs.example.com".to_owned(),
            message: "the connection was refused".to_owned(),
        })),
    );
    let client = scripted_client(
        support::https_for(&["docs.example.com"]),
        Arc::new(
            ScriptedResolver::new().answer("docs.example.com", vec![sa(93, 184, 216, 34, 443)]),
        ),
        transport,
        Arc::new(CapturingLog::new()),
        dir.path(),
    )?;
    let refused = client
        .send(&Request::get("https://docs.example.com/x"))
        .err();
    assert!(
        matches!(refused, Some(NetError::Transport { .. })),
        "{refused:?}"
    );
    Ok(())
}

#[test]
fn the_client_makes_the_second_hop_itself() -> Fallible {
    let dir = TempDir::new("net-loopback-redirect")?;
    let (second_port, second) = serve_once("after the hop")?;

    // The first listener answers a 302 to the second one, and asserts what it
    // was asked for. Nothing here is scripted: this is `reqwest` answering a
    // real request with a real redirect.
    let first = TcpListener::bind("127.0.0.1:0")?;
    let first_port = first.local_addr()?.port();
    let first_thread = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut socket, _) = first.accept()?;
        let head = read_head(&mut socket)?;
        assert!(head.starts_with("GET /start "), "the first hop was {head}");
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{second_port}/next\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(response.as_bytes())?;
        socket.flush()?;
        Ok(())
    });

    let log = Arc::new(CapturingLog::new());
    let client = Client::new(
        http_for("127.0.0.1", &[first_port, second_port]),
        NetworkMode::On,
        dir.path(),
    )?
    .with_ip_policy(loopback_ip_policy())
    .with_log(Arc::clone(&log));
    let response = client.send(&Request::get(&format!(
        "http://127.0.0.1:{first_port}/start"
    )))?;
    assert_eq!(response.status(), 200);
    assert_eq!(
        std::fs::read_to_string(response.body().path())?,
        "after the hop"
    );
    first_thread
        .join()
        .map_err(|_| "the first listener thread panicked")??;
    second
        .join()
        .map_err(|_| "the second listener thread panicked")??;

    // One line per hop. A library allowed to follow the redirect returns the
    // second answer to a client that made one request and logged one line, so
    // the count is what says who made the hop: the client, or `reqwest`.
    let lines = log.lines();
    assert_eq!(
        lines.len(),
        2,
        "the client made both hops itself: {lines:?}"
    );
    assert!(
        lines[1].contains("/next"),
        "the second hop is the redirect target: {lines:?}"
    );
    Ok(())
}

#[test]
fn a_redirect_to_a_port_the_policy_refuses_is_not_dialled() -> Fallible {
    let dir = TempDir::new("net-loopback-redirect-refused")?;
    // The second port is not in the policy, so the hop must be refused rather
    // than made. A library that followed it would reach this listener and hand
    // its 200 back.
    let second = TcpListener::bind("127.0.0.1:0")?;
    let second_port = second.local_addr()?.port();
    second.set_nonblocking(true)?;

    let first = TcpListener::bind("127.0.0.1:0")?;
    let first_port = first.local_addr()?.port();
    let first_thread = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut socket, _) = first.accept()?;
        let _ = read_head(&mut socket)?;
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{second_port}/next\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(response.as_bytes())?;
        socket.flush()?;
        Ok(())
    });

    let client = Client::new(loopback_policy(first_port), NetworkMode::On, dir.path())?
        .with_ip_policy(loopback_ip_policy());
    let refused = client
        .send(&Request::get(&format!(
            "http://127.0.0.1:{first_port}/start"
        )))
        .err();
    first_thread
        .join()
        .map_err(|_| "the first listener thread panicked")??;
    assert!(
        matches!(refused, Some(NetError::PortDenied { port, .. }) if port == second_port),
        "{refused:?}"
    );
    assert!(
        second.accept().is_err(),
        "the refused hop was dialled, so the redirect was followed before it was checked"
    );
    Ok(())
}

#[test]
fn a_name_only_the_resolver_knows_is_dialled_at_the_address_it_checked() -> Fallible {
    let dir = TempDir::new("net-loopback-name")?;
    let (port, server) = serve_once("named")?;
    // The name exists in no DNS anywhere: a transport that resolved it again
    // would fail outright, and a client that never pinned it would have nothing
    // to dial. This is the one test where the resolver, the pin and the socket
    // are all in the path at once.
    let resolver =
        Arc::new(ScriptedResolver::new().answer("pinned.example.com", vec![sa(127, 0, 0, 1, 0)]));
    let client = Client::new(
        http_for("pinned.example.com", &[port]),
        NetworkMode::On,
        dir.path(),
    )?
    .with_resolver(resolver)
    .with_ip_policy(loopback_ip_policy());
    let response = client.send(&Request::get(&format!(
        "http://pinned.example.com:{port}/named"
    )))?;
    assert_eq!(response.status(), 200);
    assert_eq!(std::fs::read_to_string(response.body().path())?, "named");
    server
        .join()
        .map_err(|_| "the listener thread panicked")??;
    Ok(())
}

#[test]
fn one_host_on_two_ports_each_request_dials_its_own_listener() -> Fallible {
    let dir = TempDir::new("net-loopback-two-ports")?;
    let (one_port, one) = serve_once("one")?;
    let (two_port, two) = serve_once("two")?;
    // One name on two ports. The pin is keyed by the host and the port, so the
    // second request does not erase the first's answer and the first request's
    // address is still the one it was checked against.
    let resolver =
        Arc::new(ScriptedResolver::new().answer("two.example.com", vec![sa(127, 0, 0, 1, 0)]));
    let client = Client::new(
        http_for("two.example.com", &[one_port, two_port]),
        NetworkMode::On,
        dir.path(),
    )?
    .with_resolver(resolver)
    .with_ip_policy(loopback_ip_policy());
    for (port, expected) in [(one_port, "one"), (two_port, "two")] {
        let response = client.send(&Request::get(&format!("http://two.example.com:{port}/x")))?;
        assert_eq!(
            std::fs::read_to_string(response.body().path())?,
            expected,
            "the request for port {port} dialled the other listener"
        );
    }
    one.join()
        .map_err(|_| "the first listener thread panicked")??;
    two.join()
        .map_err(|_| "the second listener thread panicked")??;
    Ok(())
}

#[test]
fn a_proxy_mode_request_is_dialled_through_the_proxy_and_never_at_the_target() -> Fallible {
    let dir = TempDir::new("net-loopback-proxy-mode")?;
    // The target listener is bound and never served. A client that ignored its
    // proxy mode would connect here, and the last assertion would find the
    // connection waiting in the backlog.
    let target = TcpListener::bind("127.0.0.1:0")?;
    let target_port = target.local_addr()?.port();
    target.set_nonblocking(true)?;
    let (proxy_port, proxy) = serve_proxy_once()?;

    // `localhost`, not `127.0.0.1`: the proxy host is then a *name*, so the
    // transport has to get its address from the pin table. An IP literal would
    // be dialled without asking the resolver at all, and the proxy-endpoint pin
    // would go unobserved. The deadline is short so the mutation that drops the
    // proxy is a ten-second failure rather than a thirty-second one.
    let mode = NetworkMode::parse(&format!("proxy:localhost:{proxy_port}"))?;
    let client = Client::new(
        http_for("pinned.example.com", &[target_port]).with_deadline(Duration::from_secs(10)),
        mode,
        dir.path(),
    )?
    .with_resolver(Arc::new(
        ScriptedResolver::new().answer("pinned.example.com", vec![sa(127, 0, 0, 1, 0)]),
    ))
    .with_ip_policy(loopback_ip_policy());

    let response = client.send(&Request::get(&format!(
        "http://pinned.example.com:{target_port}/via-proxy"
    )))?;
    assert_eq!(response.status(), 200);
    assert_eq!(
        std::fs::read_to_string(response.body().path())?,
        "through the proxy"
    );

    // The proxy was handed the request in absolute form, which is what says the
    // operator's proxy was obeyed rather than bypassed. With `builder.proxy()`
    // deleted the client dials the pinned target directly, this listener never
    // accepts, and the `send` above fails on its deadline instead.
    let head = proxy.join().map_err(|_| "the proxy thread panicked")??;
    assert!(
        head.starts_with(&format!(
            "GET http://pinned.example.com:{target_port}/via-proxy "
        )),
        "the proxy was asked for the target: {head}"
    );
    // And the target was never dialled. `accept` on a non-blocking listener
    // returns `WouldBlock` when nothing is waiting, which is the pass.
    assert!(
        target.accept().is_err(),
        "the target listener was dialled, so the request bypassed the proxy"
    );
    Ok(())
}

/// The test the proxy test runs in a child process, where the environment can be
/// set safely.
const PROXY_CHILD: &str = "an_environment_proxy_does_not_reach_a_direct_request";
#[test]
fn an_environment_proxy_is_ignored_in_on_mode() -> Fallible {
    // `std::env::set_var` cannot be called from safe code in edition 2024, and
    // this workspace does not grant the exemption that would take, so the
    // environment is set where it can be set safely: on a child process. The
    // proxy it names is a closed port, so a client that honoured it cannot
    // connect at all, while one that ignores it reaches the listener the child
    // binds.
    let dead = TcpListener::bind("127.0.0.1:0")?;
    let dead_port = dead.local_addr()?.port();
    drop(dead);
    let proxy = format!("http://127.0.0.1:{dead_port}");
    let output = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", PROXY_CHILD, "--ignored", "--nocapture"])
        .env("HTTP_PROXY", &proxy)
        .env("http_proxy", &proxy)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .output()?;
    assert!(
        output.status.success(),
        "a direct request went to HTTP_PROXY, or the child could not reach its listener:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
#[ignore = "started by an_environment_proxy_is_ignored_in_on_mode, in a process whose HTTP_PROXY is set"]
fn an_environment_proxy_does_not_reach_a_direct_request() -> Fallible {
    if std::env::var_os("HTTP_PROXY").is_none() {
        return Err("this test is only meaningful with a proxy in the environment".into());
    }
    let dir = TempDir::new("net-loopback-proxy")?;
    let (port, server) = serve_once("direct")?;
    let client = Client::new(loopback_policy(port), NetworkMode::On, dir.path())?
        .with_ip_policy(loopback_ip_policy());
    let response = client.send(&Request::get(&format!("http://127.0.0.1:{port}/direct")))?;
    assert_eq!(response.status(), 200);
    server
        .join()
        .map_err(|_| "the listener thread panicked")??;
    Ok(())
}

#[test]
fn an_https_target_reaches_the_wire() -> Fallible {
    let dir = TempDir::new("net-loopback-tls")?;
    // The listener accepts and then says nothing, so the handshake cannot
    // finish and the request fails - which is fine, because what this asserts is
    // the connection. With no TLS backend linked, `reqwest` refuses an `https`
    // scheme before it dials anything, and this test is the one that says so.
    //
    // It does not prove that a *bad* certificate is refused, and that gap is
    // deferred on the ground it can be defended on, not on scope: rustls with
    // the bundled webpki roots refuses an unverifiable certificate by
    // construction, and this test is what pins the feature selection that puts
    // that verifier in the path. The scope argument an earlier report gave was
    // wrong - `Cargo.toml`, `Cargo.lock` and `scripts/scaffold.py` are all in
    // this item's scope, and a dev-dependency would live in
    // `crates/replen-net/Cargo.toml`, which `crates/replen-net/**` covers. What is
    // missing is a certificate-serving listener, which needs a TLS server
    // dependency this crate does not have; that cost was not taken here, and it
    // is a gap, not a proof.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let dialled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&dialled);
    std::thread::spawn(move || -> std::io::Result<()> {
        let (mut socket, _) = listener.accept()?;
        flag.store(true, Ordering::SeqCst);
        let mut byte = [0u8; 1];
        let _ = socket.read(&mut byte)?;
        Ok(())
    });

    let client = Client::new(
        support::loopback_tls_policy(port),
        NetworkMode::On,
        dir.path(),
    )?
    .with_ip_policy(loopback_ip_policy());
    let refused = client
        .send(&Request::get(&format!("https://127.0.0.1:{port}/x")))
        .err();
    assert!(
        dialled.load(Ordering::SeqCst),
        "an https target must reach the wire rather than be refused by the scheme: {refused:?}"
    );
    assert!(
        matches!(refused, Some(NetError::Transport { .. })),
        "the handshake cannot finish against a listener with no certificate: {refused:?}"
    );
    Ok(())
}
