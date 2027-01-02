//! Download of the first data (`overpass run`), continued after a break.

use anyhow::{Context, Result, bail};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// A database with its temporary files next to the downloaded file takes
/// less than this many times the size of the file.
const SPACE: u64 = 6;

/// Download `url` to `to`. The part of an earlier attempt is kept in
/// `to`.part and continued if the file on the server is still the same.
pub fn download(url: &str, to: &Path) -> Result<()> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent(concat!("overpass-rust/", env!("CARGO_PKG_VERSION")))
        .build();
    let mut wait = 1;
    loop {
        let before = part_size(to);
        let e = match attempt(&agent, url, to) {
            Ok(()) => return Ok(()),
            Err(e) if !e.is::<Broken>() => return Err(e),
            Err(e) => e,
        };
        wait = if part_size(to) > before {
            1
        } else {
            (wait * 2).min(300)
        };
        eprintln!("run: {e:#}; trying again in {wait} s");
        std::thread::sleep(Duration::from_secs(wait));
    }
}

/// An error of the network or the server, after which it is worth trying again.
#[derive(Debug)]
struct Broken(String);

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "download interrupted: {}", self.0)
    }
}

impl std::error::Error for Broken {}

fn part_size(to: &Path) -> u64 {
    std::fs::metadata(to.with_extension("part")).map_or(0, |m| m.len())
}

fn attempt(agent: &ureq::Agent, url: &str, to: &Path) -> Result<()> {
    let (part, tag) = (to.with_extension("part"), to.with_extension("etag"));
    let have = part_size(to);
    let mut request = agent.get(url);
    if let (1.., Ok(etag)) = (have, std::fs::read_to_string(&tag)) {
        request = request
            .set("Range", &format!("bytes={have}-"))
            .set("If-Range", &etag);
    }
    let response = match request.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code @ 400..=499, _)) if ![408, 416, 429].contains(&code) => {
            bail!("{url}: status {code}")
        }
        Err(ureq::Error::Status(416, _)) => {
            std::fs::remove_file(&part)?;
            bail!(Broken("the file on the server changed".into()))
        }
        Err(e) => bail!(Broken(e.to_string())),
    };
    let start = if response.status() == 206 { have } else { 0 };
    let length: u64 = response
        .header("Content-Length")
        .and_then(|l| l.parse().ok())
        .with_context(|| format!("{url}: the server does not give the size of the file"))?;
    let size = start + length;
    let mut out = File::options()
        .create(true)
        .append(true)
        .open(&part)
        .with_context(|| format!("writing {}", part.display()))?;
    if start == 0 {
        out.set_len(0)?;
        match response.header("ETag") {
            Some(e) => std::fs::write(&tag, e)?,
            None => drop(std::fs::remove_file(&tag)),
        }
    }
    check_space(to, size * SPACE - start)?;
    eprintln!("run: downloading {url}, {} MB", size / 1_000_000);
    copy(response.into_reader(), &mut out, start, size)?;
    out.sync_all()?;
    std::fs::rename(&part, to)?;
    Ok(())
}

fn check_space(to: &Path, need: u64) -> Result<()> {
    let s = rustix::fs::statvfs(to.parent().context("no directory")?)?;
    let free = s.f_bavail * s.f_frsize;
    if free < need {
        bail!(
            "not enough space for {}: about {} GB needed, {} GB free",
            to.display(),
            need.div_ceil(1_000_000_000),
            free / 1_000_000_000
        );
    }
    Ok(())
}

fn copy(mut from: impl Read, to: &mut File, mut done: u64, size: u64) -> Result<()> {
    let mut buf = vec![0; 1 << 20];
    let mut said = Instant::now();
    while done < size {
        let n = match from.read(&mut buf) {
            Ok(0) => bail!(Broken(format!("{done} of {size} bytes received"))),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => bail!(Broken(e.to_string())),
        };
        to.write_all(&buf[..n]).context("writing the download")?;
        done += n as u64;
        if said.elapsed() >= Duration::from_secs(60) {
            said = Instant::now();
            eprintln!(
                "run: {} of {} MB ({} %)",
                done / 1_000_000,
                size / 1_000_000,
                done * 100 / size
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    /// Serves `data`, one answer per ETag, and breaks off all but the last in the middle.
    /// Returns the address and the `Range` headers received.
    fn server(
        data: Vec<u8>,
        etags: Vec<&'static str>,
    ) -> (String, std::sync::mpsc::Receiver<Option<String>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.osm.pbf", l.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let last = etags.len() - 1;
            for (i, etag) in etags.into_iter().enumerate() {
                let (mut c, _) = l.accept().unwrap();
                let (mut range, mut same) = (None, false);
                for line in BufReader::new(c.try_clone().unwrap()).lines() {
                    let line = line.unwrap();
                    if let Some(r) = line.strip_prefix("Range: bytes=") {
                        range = Some(r.trim_end_matches('-').to_string());
                    }
                    same |= line == format!("If-Range: {etag}");
                    if line.is_empty() {
                        break;
                    }
                }
                let from = range
                    .as_ref()
                    .filter(|_| same)
                    .map_or(0, |r| r.parse().unwrap());
                tx.send(range).unwrap();
                let rest = &data[from..];
                let status = if from > 0 { "206 Partial" } else { "200 OK" };
                write!(
                    c,
                    "HTTP/1.1 {status}\r\nETag: {etag}\r\nContent-Length: {}\r\n\r\n",
                    rest.len()
                )
                .unwrap();
                let n = if i < last { rest.len() / 2 } else { rest.len() };
                c.write_all(&rest[..n]).unwrap();
            }
        });
        (url, rx)
    }

    #[test]
    fn download_continues_only_the_same_file() {
        let dir = std::env::temp_dir().join(format!("download-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7 / 5) as u8).collect();
        for (etags, second) in [
            (vec!["\"a\"", "\"a\""], "150000"),
            (vec!["\"a\"", "\"b\""], "150000"),
        ] {
            let to = dir.join(format!("{}.osm.pbf", etags[1].trim_matches('"')));
            let (url, ranges) = server(data.clone(), etags);
            download(&url, &to).unwrap();
            assert_eq!(ranges.recv().unwrap(), None);
            assert_eq!(ranges.recv().unwrap().as_deref(), Some(second));
            assert!(std::fs::read(&to).unwrap() == data);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
