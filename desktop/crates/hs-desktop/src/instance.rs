//! One running hachistep per user on Windows and Linux, where the system
//! starts a new process for every opened file. macOS hands files to the
//! running app itself.
//!
//! The running app listens on a loopback port and writes the port with a
//! random token to a file in the user's data folder, which other users
//! cannot read. A later launch sends the token and its files there and
//! exits. A file left by a crash names a port nobody answers on, so the
//! later launch becomes the running app.

use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    sync::mpsc,
    time::Duration,
};

fn record() -> PathBuf {
    crate::settings::data_dir().join("instance")
}

/// Hand `paths` to the running app. Returns whether it took them.
pub(crate) fn hand_off(paths: &[PathBuf]) -> bool {
    hand_off_at(&record(), paths)
}

/// Become the running app: each later launch's files arrive on the
/// returned channel, an empty list for a launch without files.
pub(crate) fn listen() -> Option<mpsc::Receiver<Vec<PathBuf>>> {
    listen_at(record())
}

fn hand_off_at(record: &std::path::Path, paths: &[PathBuf]) -> bool {
    let Ok(text) = std::fs::read_to_string(record) else {
        return false;
    };
    let Some((port, token)) = text.trim().split_once(' ') else {
        return false;
    };
    let Ok(port) = port.parse::<u16>() else {
        return false;
    };
    let sent = (|| -> std::io::Result<()> {
        let mut stream = TcpStream::connect_timeout(
            &(Ipv4Addr::LOCALHOST, port).into(),
            Duration::from_millis(500),
        )?;
        let mut message = format!("{token}\n");
        for path in paths {
            let path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
            message.push_str(&path.to_string_lossy());
            message.push('\n');
        }
        stream.write_all(message.as_bytes())
    })();
    sent.is_ok()
}

fn listen_at(path: PathBuf) -> Option<mpsc::Receiver<Vec<PathBuf>>> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    let token: String = (0..2)
        .map(|_| {
            use std::hash::{BuildHasher, Hasher};
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u32(std::process::id());
            format!("{:016x}", hasher.finish())
        })
        .collect();
    std::fs::create_dir_all(path.parent()?).ok()?;
    let mut file = std::fs::OpenOptions::new();
    file.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    file.open(&path)
        .and_then(|mut file| file.write_all(format!("{port} {token}").as_bytes()))
        .ok()?;
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut lines = BufReader::new(stream).lines().map_while(Result::ok);
            if lines.next().as_deref() != Some(token.as_str()) {
                continue;
            }
            let paths = lines.filter(|line| !line.is_empty()).map(PathBuf::from);
            if send.send(paths.collect()).is_err() {
                return;
            }
        }
    });
    Some(receive)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn a_later_launch_hands_its_files_to_the_running_app_and_only_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("instance");
        assert!(!hand_off_at(&record, &[]), "no app is running");

        let launches = listen_at(record.clone()).unwrap();
        let files = [
            dir.path().join("Furret.hachi"),
            dir.path().join("b.pwstate"),
        ];
        assert!(hand_off_at(&record, &files));
        let received = launches.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(received, files);
        assert!(hand_off_at(&record, &[]));
        assert!(launches
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_empty());

        // A launch without the token is ignored.
        let (port, _) = std::fs::read_to_string(&record)
            .unwrap()
            .split_once(' ')
            .map(|(p, t)| (p.to_owned(), t.to_owned()))
            .unwrap();
        std::fs::write(&record, format!("{port} wrong")).unwrap();
        assert!(hand_off_at(&record, &files));
        assert!(launches.recv_timeout(Duration::from_millis(300)).is_err());

        // A record left by a crash names a port nobody answers on.
        let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let stale = closed.local_addr().unwrap().port();
        drop(closed);
        std::fs::write(&record, format!("{stale} token")).unwrap();
        assert!(!hand_off_at(&record, &files));
    }
}
