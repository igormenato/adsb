mod common;
use common::*;

use std::io::{self, Write};
use std::time::{Duration, Instant};

use nix::unistd::read;
use trck::{ACK_LEN, Cmd, FRAME_LEN, Fix, Health, pack_cmd, unpack_frame};

#[test]
fn json_stdin_writes_a_pty_frame() {
    let mut pty = Pty::open();
    let mut sender = spawn_hex_stdin(&pty.path());
    let mut stdin = sender.0.stdin.take().expect("stdin");
    writeln!(stdin, "{PUBLISHED_LINE}").expect("line");
    stdin.flush().expect("flush");
    let frames = wait_frames(&mut pty.master, 1, Duration::from_secs(2));
    assert_eq!(frames[0], PUBLISHED);
    assert!(sender.0.try_wait().unwrap().is_none());
}

#[test]
fn a_tty_writes_a_decoded_frame() {
    let (listener, port) = listen();
    let mut pty = Pty::open();
    let mut sender = spawn_uart(port, &pty.path());
    let (mut sock, _) = listener.accept().expect("accept");
    write_line(&mut sock);
    let frames = wait_frames(&mut pty.master, 1, Duration::from_secs(2));
    assert_eq!(frames[0], PUBLISHED);
    assert!(sender.0.try_wait().unwrap().is_none());
}

#[test]
fn queued_tty_frames_survive_reconnect() {
    let (listener, port) = listen();
    let mut pty = Pty::open();
    let mut sender = spawn_uart(port, &pty.path());
    {
        let (mut sock, _) = listener.accept().expect("accept");
        write_line(&mut sock);
    }
    let (mut sock, _) = listener.accept().expect("accept");
    writeln!(sock, "{SECOND_LINE}").expect("second");
    let frames = wait_frames(&mut pty.master, 2, Duration::from_secs(5));
    assert_eq!(frames[0], PUBLISHED);
    assert_eq!(frames[1], SECOND);
    assert!(sender.0.try_wait().unwrap().is_none());
}

#[test]
fn a_full_tty_drops_ordinary_json_and_keeps_7700() {
    let (listener, port) = listen();
    let mut pty = Pty::open();
    let mut sender = spawn_uart(port, &pty.path());
    let (mut sock, _) = listener.accept().expect("accept");
    fill_until_blocked(&pty.slave);
    sock.set_nodelay(true).expect("nodelay");
    let mut body = String::new();
    for icao in 0..=QUEUE as u32 {
        body.push_str(&format!(
            r#"{{"now":1700000000,"hex":"{icao:06x}","lat":1,"lon":2}}"#
        ));
        body.push('\n');
    }
    body.push_str(EMERGENCY_LINE);
    body.push('\n');
    sock.write_all(body.as_bytes()).expect("lines");
    let kept = pack_frame_line(EMERGENCY_LINE);
    let frames = wait_frames_until(&mut pty.master, Duration::from_secs(5), |frames| {
        frames.last() == Some(&kept)
    });
    let icaos: Vec<u32> = frames.iter().map(|frame| frame_icao(frame)).collect();
    assert!(!icaos.contains(&1), "{icaos:?}");
    assert_eq!(frames.last().copied(), Some(kept));
    assert!(sender.0.try_wait().unwrap().is_none());
}

fn pack_frame_line(line: &str) -> [u8; FRAME_LEN] {
    trck::pack_frame(&trck::fix_from_json_line(line.as_bytes()).expect("line"))
}

#[test]
fn a_full_tty_of_emergencies_drops_ordinary_json() {
    let (listener, port) = listen();
    let mut pty = Pty::open();
    let mut sender = spawn_uart(port, &pty.path());
    let (mut sock, _) = listener.accept().expect("accept");
    fill_until_blocked(&pty.slave);
    sock.set_nodelay(true).expect("nodelay");
    let mut body = String::new();
    for icao in 1..=QUEUE as u32 {
        body.push_str(&format!(
            r#"{{"now":1700000000,"hex":"{icao:06x}","lat":1,"lon":2,"squawk":"7700"}}"#
        ));
        body.push('\n');
    }
    let ordinary = r#"{"now":1700000000,"hex":"00aaaa","lat":1,"lon":2}"#;
    let later = r#"{"now":1700000000,"hex":"00e001","lat":1,"lon":2,"squawk":"7700"}"#;
    body.push_str(ordinary);
    body.push('\n');
    body.push_str(later);
    body.push('\n');
    sock.write_all(body.as_bytes()).expect("lines");
    let kept = pack_frame_line(later);
    let frames = wait_frames_until(&mut pty.master, Duration::from_secs(5), |frames| {
        frames.last() == Some(&kept)
    });
    let icaos: Vec<u32> = frames.iter().map(|frame| frame_icao(frame)).collect();
    assert!(!icaos.contains(&0x00aaaa), "{icaos:?}");
    assert_eq!(frames.last().copied(), Some(kept));
    assert!(sender.0.try_wait().unwrap().is_none());
}

#[test]
fn csv_is_written_while_the_tty_is_full() {
    let table = table_arg();
    let (listener, port) = listen();
    let pty = Pty::open();
    let mut sender = spawn_uart_table(port, &pty.path(), &table);
    let (mut sock, _) = listener.accept().expect("accept");
    fill_until_blocked(&pty.slave);
    let before = now_secs();
    write_line(&mut sock);
    let rows = wait_csv_rows(&table, 1, Duration::from_secs(2));
    let after = now_secs() + 1;
    let expect = Fix {
        aircraft: published_aircraft(),
    };
    assert_csv_row(&rows[0], &expect, before, after);
    assert!(sender.0.try_wait().unwrap().is_none());
}

fn wait_tacks(master: &mut serialport::TTYPort, n: usize, timeout: Duration) -> Vec<[u8; ACK_LEN]> {
    set_nonblocking(master);
    let mut raw = Vec::new();
    let started = Instant::now();
    loop {
        let mut tmp = [0u8; 4096];
        match read(as_fd(master), &mut tmp) {
            Ok(0) => {}
            Ok(count) => {
                raw.extend_from_slice(&tmp[..count]);
                let tacks: Vec<[u8; ACK_LEN]> = raw
                    .windows(ACK_LEN)
                    .filter(|w| w.starts_with(b"TACK"))
                    .filter_map(|w| w.try_into().ok())
                    .collect();
                if tacks.len() >= n {
                    return tacks;
                }
            }
            Err(err) => {
                let err = io::Error::from(err);
                assert!(
                    err.kind() == io::ErrorKind::WouldBlock
                        || err.kind() == io::ErrorKind::Interrupted,
                    "{err}"
                );
            }
        }
        if started.elapsed() > timeout {
            panic!("got {} bytes waiting for {n} TACK", raw.len());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn pause_then_status_both_ack() {
    let (listener, port) = listen();
    let mut pty = Pty::open();
    let mut sender = spawn_uart(port, &pty.path());
    let (_sock, _) = listener.accept().expect("accept");
    pty.master.write_all(&pack_cmd(Cmd::Pause)).expect("pause");
    pty.master
        .write_all(&pack_cmd(Cmd::Status))
        .expect("status");
    pty.master.flush().expect("flush");
    let tacks = wait_tacks(&mut pty.master, 2, Duration::from_secs(3));
    assert_eq!(tacks[0][4], Cmd::Pause as u8);
    assert_eq!(tacks[0][5], 0);
    assert_eq!(tacks[0][6], Health::Paused as u8);
    assert_eq!(tacks[1][4], Cmd::Status as u8);
    assert_eq!(tacks[1][5], 0);
    assert_eq!(tacks[1][6], Health::Paused as u8);
    assert!(sender.0.try_wait().unwrap().is_none());
}

#[test]
fn uart_restart_acks_then_exits() {
    let (listener, port) = listen();
    let mut pty = Pty::open();
    let mut sender = spawn_uart(port, &pty.path());
    let (_sock, _) = listener.accept().expect("accept");
    pty.master
        .write_all(&pack_cmd(Cmd::Restart))
        .expect("restart");
    pty.master.flush().expect("flush");
    let tacks = wait_tacks(&mut pty.master, 1, Duration::from_secs(3));
    assert_eq!(tacks[0][4], Cmd::Restart as u8);
    assert_eq!(tacks[0][5], 0);
    assert_eq!(tacks[0][6], Health::Ok as u8);
    let status = wait_exit(&mut sender.0, Duration::from_secs(3));
    assert!(!status.success(), "{status}");
}

#[test]
fn ascii_pause_ping_resume_acks() {
    let (listener, port) = listen();
    let mut pty = Pty::open();
    let mut sender = spawn_uart(port, &pty.path());
    let (_sock, _) = listener.accept().expect("accept");
    pty.master
        .write_all(b"PAUSE\r\nPING\r\nRESUME\n")
        .expect("ascii");
    pty.master.flush().expect("flush");
    let tacks = wait_tacks(&mut pty.master, 3, Duration::from_secs(3));
    assert_eq!(tacks.len(), 3);
    assert_eq!(tacks[0][4], Cmd::Pause as u8);
    assert_eq!(tacks[0][5], 0);
    assert_eq!(tacks[0][6], Health::Paused as u8);
    assert_eq!(tacks[1][4], Cmd::Ping as u8);
    assert_eq!(tacks[1][5], 0);
    assert_eq!(tacks[1][6], Health::Paused as u8);
    assert_eq!(tacks[2][4], Cmd::Resume as u8);
    assert_eq!(tacks[2][5], 0);
    assert_eq!(tacks[2][6], Health::Ok as u8);
    assert!(sender.0.try_wait().unwrap().is_none());
}

#[test]
fn ascii_status_and_status_adsb_ack_as_ping() {
    let (listener, port) = listen();
    let mut pty = Pty::open();
    let mut sender = spawn_uart(port, &pty.path());
    let (_sock, _) = listener.accept().expect("accept");
    pty.master
        .write_all(b"STATUS\nSTATUS_ADSB\nPING\n")
        .expect("ascii");
    pty.master.flush().expect("flush");
    let tacks = wait_tacks(&mut pty.master, 3, Duration::from_secs(3));
    assert_eq!(tacks.len(), 3);
    for tack in &tacks {
        assert_eq!(tack[4], Cmd::Ping as u8);
        assert_eq!(tack[5], 0);
        assert_eq!(tack[6], Health::Ok as u8);
    }
    assert!(sender.0.try_wait().unwrap().is_none());
}

#[test]
fn uart_hangup_reopens_and_acks() {
    let (listener, port) = listen();
    let link = unique_path("uart");
    let first = Pty::open();
    std::os::unix::fs::symlink(first.path(), &link).expect("link");
    let mut sender = spawn_uart(port, link.to_str().expect("utf8"));
    let (_sock, _) = listener.accept().expect("accept");
    drop(first);
    std::thread::sleep(Duration::from_millis(80));
    let mut second = Pty::open();
    std::fs::remove_file(&link).expect("unlink");
    std::os::unix::fs::symlink(second.path(), &link).expect("relink");
    std::thread::sleep(Duration::from_millis(200));
    second
        .master
        .write_all(&pack_cmd(Cmd::Pause))
        .expect("pause");
    second.master.flush().expect("flush");
    let tacks = wait_tacks(&mut second.master, 1, Duration::from_secs(3));
    assert_eq!(tacks[0][4], Cmd::Pause as u8);
    assert_eq!(tacks[0][5], 0);
    assert!(sender.0.try_wait().unwrap().is_none());
    let _ = std::fs::remove_file(&link);
}

fn collect_trck(raw: &[u8]) -> Vec<[u8; FRAME_LEN]> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        if raw[i..].starts_with(b"TRCK") && i + FRAME_LEN <= raw.len() {
            let mut frame = [0u8; FRAME_LEN];
            frame.copy_from_slice(&raw[i..i + FRAME_LEN]);
            if unpack_frame(&frame).is_some() {
                out.push(frame);
                i += FRAME_LEN;
                continue;
            }
        }
        if raw[i..].starts_with(b"TACK") && i + ACK_LEN <= raw.len() {
            i += ACK_LEN;
            continue;
        }
        i += 1;
    }
    out
}

fn read_some(master: &mut serialport::TTYPort, timeout: Duration) -> Vec<u8> {
    set_nonblocking(master);
    let mut raw = Vec::new();
    let started = Instant::now();
    loop {
        let mut tmp = [0u8; 4096];
        match read(as_fd(master), &mut tmp) {
            Ok(0) => {}
            Ok(count) => raw.extend_from_slice(&tmp[..count]),
            Err(err) => {
                let err = io::Error::from(err);
                assert!(
                    err.kind() == io::ErrorKind::WouldBlock
                        || err.kind() == io::ErrorKind::Interrupted,
                    "{err}"
                );
            }
        }
        if started.elapsed() > timeout {
            return raw;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn simulation_acks_and_drops_live_until_resume() {
    let (listener, port) = listen();
    let mut pty = Pty::open();
    let mut sender = spawn_uart(port, &pty.path());
    let (mut sock, _) = listener.accept().expect("accept");
    pty.master.write_all(b"SIMULATION\n").expect("sim");
    pty.master.flush().expect("flush");
    let tacks = wait_tacks(&mut pty.master, 1, Duration::from_secs(3));
    assert_eq!(tacks[0][4], Cmd::Simulation as u8);
    assert_eq!(tacks[0][5], 0);
    assert_eq!(tacks[0][6], Health::Sim as u8);

    write_line(&mut sock);
    let later = collect_trck(&read_some(&mut pty.master, Duration::from_secs(1)));
    assert!(later.is_empty(), "live frames during sim: {later:?}");

    pty.master.write_all(b"RESUME\n").expect("resume");
    pty.master.flush().expect("flush");
    let tacks = wait_tacks(&mut pty.master, 1, Duration::from_secs(3));
    assert_eq!(tacks[0][4], Cmd::Resume as u8);
    assert_eq!(tacks[0][6], Health::Ok as u8);

    writeln!(sock, "{SECOND_LINE}").expect("after resume");
    let frames = wait_frames(&mut pty.master, 1, Duration::from_secs(3));
    assert_eq!(frames[0], SECOND);
    assert!(sender.0.try_wait().unwrap().is_none());
}
