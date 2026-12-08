use std::io::{Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

pub struct ModelFile {
    pub name: &'static str,
    pub url_path: &'static str,
    pub repo_path: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

pub const HF_BASE: &str = "https://huggingface.co";

#[cfg(test)]
const REVISION: &str = "761b726dd34fb83930e26aab4e9ac3899aa1fa78";

pub const E5_SMALL_FILES: [ModelFile; 2] = [
    ModelFile {
        name: "tokenizer.json",
        url_path: "/Xenova/multilingual-e5-small/resolve/761b726dd34fb83930e26aab4e9ac3899aa1fa78/tokenizer.json",
        repo_path: "tokenizer.json",
        size: 17_082_730,
        sha256: "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39",
    },
    ModelFile {
        name: "model_quantized.onnx",
        url_path: "/Xenova/multilingual-e5-small/resolve/761b726dd34fb83930e26aab4e9ac3899aa1fa78/onnx/model_quantized.onnx",
        repo_path: "onnx/model_quantized.onnx",
        size: 118_308_185,
        sha256: "f80102d3f2a1229f387d3c81909990d8945513e347b0eab049f7de3c6f98c193",
    },
];

pub fn installed(dir: &Path, files: &[ModelFile]) -> bool {
    files.iter().all(|file| {
        std::fs::metadata(dir.join(file.name))
            .map(|metadata| metadata.len() == file.size)
            .unwrap_or(false)
    })
}

pub fn install_from_dir(
    source: &Path,
    dir: &Path,
    files: &[ModelFile],
    report: &mut dyn FnMut(String),
) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    for file in files {
        if already_installed(dir, file) {
            report(format!("{}: already installed", file.name));
            continue;
        }
        let source_path = source.join(file.repo_path);
        let input = std::fs::File::open(&source_path)
            .map_err(|error| format!("cannot read {}: {error}", source_path.display()))?;
        place(input, dir, file, report)?;
    }

    Ok(())
}

pub fn download(
    base_url: &str,
    dir: &Path,
    files: &[ModelFile],
    report: &mut dyn FnMut(String),
) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(30)))
        .timeout_recv_response(Some(std::time::Duration::from_secs(60)))
        .max_redirects(10)
        .user_agent(format!("ck/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    for file in files {
        if already_installed(dir, file) {
            report(format!("{}: already installed", file.name));
            continue;
        }
        let url = format!("{}{}", base_url.trim_end_matches('/'), file.url_path);
        let mut response = agent
            .get(&url)
            .call()
            .map_err(|error| format!("{}: cannot download {url}: {error}", file.name))?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(format!("{}: HTTP {status} from {url}", file.name));
        }
        let body = response.body_mut();
        let reader = body.with_config().limit(file.size + 1).reader();
        place(reader, dir, file, report)?;
    }

    Ok(())
}

fn already_installed(dir: &Path, file: &ModelFile) -> bool {
    let path = dir.join(file.name);
    let Ok(metadata) = std::fs::metadata(&path) else {
        return false;
    };
    if metadata.len() != file.size {
        return false;
    }
    let Ok(mut input) = std::fs::File::open(&path) else {
        return false;
    };
    let Ok(hash) = hash_reader(&mut input) else {
        return false;
    };

    hash == file.sha256
}

fn place(
    mut source: impl Read,
    dir: &Path,
    file: &ModelFile,
    report: &mut dyn FnMut(String),
) -> Result<(), String> {
    let part = dir.join(format!("{}.part", file.name));
    let mut output = std::fs::File::create(&part)
        .map_err(|error| format!("cannot write {}: {error}", part.display()))?;
    let mut hasher = Sha256::new();
    let mut got: u64 = 0;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = source
            .read(&mut buffer)
            .map_err(|error| format!("{}: cannot read the download: {error}", file.name))?;
        if read == 0 {
            break;
        }
        got += read as u64;
        if got > file.size {
            drop(output);
            let _ = std::fs::remove_file(&part);
            return Err(mismatch(file, &format!("{got} bytes")));
        }
        hasher.update(&buffer[..read]);
        output
            .write_all(&buffer[..read])
            .map_err(|error| format!("cannot write {}: {error}", part.display()))?;
    }
    output
        .flush()
        .map_err(|error| format!("cannot write {}: {error}", part.display()))?;
    drop(output);

    if got != file.size {
        let _ = std::fs::remove_file(&part);
        return Err(mismatch(file, &format!("{got} bytes")));
    }
    let digest = hex(&hasher.finalize());
    if digest != file.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err(format!(
            "{}: sha256 {digest} does not match the pinned {}; nothing was installed for this file",
            file.name, file.sha256
        ));
    }
    std::fs::rename(&part, dir.join(file.name))
        .map_err(|error| format!("cannot move {} into place: {error}", part.display()))?;
    let megabytes = file.size as f64 / (1024.0 * 1024.0);
    report(format!(
        "{}: installed ({megabytes:.1} MB, sha256 verified)",
        file.name
    ));

    Ok(())
}

fn mismatch(file: &ModelFile, got: &str) -> String {
    format!(
        "{}: {got} does not match the pinned {} bytes; nothing was installed for this file",
        file.name, file.size
    )
}

fn hash_reader(reader: &mut impl Read) -> Result<String, std::io::Error> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push_str(&format!("{byte:02x}"));
    }

    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestServer {
        base: String,
        requests: Arc<AtomicUsize>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            let _ = std::net::TcpStream::connect(self.base.trim_start_matches("http://"));
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn serve(files: &'static [(&'static str, &'static str, &'static str)]) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let base = format!("http://{address}");
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        let base_for_thread = base.clone();
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 {
                        break;
                    }
                    if header.trim().is_empty() {
                        break;
                    }
                }
                counter.fetch_add(1, Ordering::SeqCst);
                let (status, headers, body) = match files.iter().find(|(name, _, _)| *name == path)
                {
                    Some((_, "302", _)) => (
                        "302 Found",
                        format!("Location: {base_for_thread}/data/a\r\n"),
                        String::new(),
                    ),
                    Some((_, "307", _)) => (
                        "307 Temporary Redirect",
                        "Location: /data/b\r\n".to_string(),
                        String::new(),
                    ),
                    Some((_, _, body)) => ("200 OK", String::new(), body.to_string()),
                    None => ("404 Not Found", String::new(), String::new()),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
        });

        TestServer {
            base,
            requests,
            thread: Some(thread),
        }
    }

    fn manifest(name: &'static str, url_path: &'static str, body: &str) -> ModelFile {
        ModelFile {
            name,
            url_path,
            repo_path: name,
            size: body.len() as u64,
            sha256: Box::leak(hex(&Sha256::digest(body.as_bytes())).into_boxed_str()),
        }
    }

    #[test]
    fn download_follows_redirects_and_verifies() {
        let temp = tempfile::tempdir().unwrap();
        let server = serve(&[
            ("/a", "302", ""),
            ("/data/a", "200", "alpha-body"),
            ("/b", "307", ""),
            ("/data/b", "200", "beta-body"),
        ]);
        let files = [
            manifest("a.bin", "/a", "alpha-body"),
            manifest("b.bin", "/b", "beta-body"),
        ];
        let mut lines = Vec::new();

        download(&server.base, temp.path(), &files, &mut |line| {
            lines.push(line)
        })
        .unwrap();

        assert_eq!(
            std::fs::read_to_string(temp.path().join("a.bin")).unwrap(),
            "alpha-body"
        );
        assert_eq!(
            std::fs::read_to_string(temp.path().join("b.bin")).unwrap(),
            "beta-body"
        );
        assert!(!temp.path().join("a.bin.part").exists());
        assert!(lines.iter().any(|line| line.contains("sha256 verified")));
    }

    #[test]
    fn sha_mismatch_installs_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let server = serve(&[("/a", "200", "other-body")]);
        let pinned = ModelFile {
            name: "a.bin",
            url_path: "/a",
            repo_path: "a.bin",
            size: "other-body".len() as u64,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        };

        let error = download(&server.base, temp.path(), &[pinned], &mut |_| {}).unwrap_err();

        assert!(error.contains("a.bin"), "{error}");
        assert!(error.contains("does not match"), "{error}");
        assert!(!temp.path().join("a.bin").exists());
        assert!(!temp.path().join("a.bin.part").exists());
    }

    #[test]
    fn oversized_body_stops_the_download() {
        let temp = tempfile::tempdir().unwrap();
        let server = serve(&[("/a", "200", "much-longer-than-pinned")]);
        let files = [manifest("a.bin", "/a", "short")];

        let error = download(&server.base, temp.path(), &files, &mut |_| {}).unwrap_err();

        assert!(error.contains("does not match"), "{error}");
        assert!(!temp.path().join("a.bin.part").exists());
    }

    #[test]
    fn install_from_dir_copies_and_verifies() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        let files = [manifest("copy.bin", "/unused", "copied-body")];
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("copy.bin"), "copied-body").unwrap();

        install_from_dir(&source, &target, &files, &mut |_| {}).unwrap();

        assert_eq!(
            std::fs::read_to_string(target.join("copy.bin")).unwrap(),
            "copied-body"
        );
    }

    #[test]
    fn install_from_dir_refuses_a_wrong_file() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        let files = [manifest("copy.bin", "/unused", "copied-body")];
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("copy.bin"), "wrong-body!").unwrap();

        let error = install_from_dir(&source, &target, &files, &mut |_| {}).unwrap_err();

        assert!(error.contains("does not match"), "{error}");
        assert!(!target.join("copy.bin").exists());
    }

    #[test]
    fn already_installed_files_are_not_fetched_again() {
        let temp = tempfile::tempdir().unwrap();
        let server = serve(&[("/a", "302", ""), ("/data/a", "200", "alpha-body")]);
        let files = [manifest("a.bin", "/a", "alpha-body")];

        download(&server.base, temp.path(), &files, &mut |_| {}).unwrap();
        let after_first = server.requests.load(Ordering::SeqCst);
        download(&server.base, temp.path(), &files, &mut |_| {}).unwrap();

        assert_eq!(server.requests.load(Ordering::SeqCst), after_first);
    }

    #[test]
    fn installed_needs_every_file_with_its_size() {
        let temp = tempfile::tempdir().unwrap();
        let files = [manifest("a.bin", "/a", "alpha-body")];

        assert!(!installed(temp.path(), &files));
        std::fs::write(temp.path().join("a.bin"), "alpha-body").unwrap();
        assert!(installed(temp.path(), &files));
        std::fs::write(temp.path().join("a.bin"), "short").unwrap();
        assert!(!installed(temp.path(), &files));
    }

    #[test]
    fn pinned_manifest_matches_the_scout() {
        assert_eq!(E5_SMALL_FILES[0].name, "tokenizer.json");
        assert_eq!(E5_SMALL_FILES[0].size, 17_082_730);
        assert_eq!(
            E5_SMALL_FILES[0].sha256,
            "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39"
        );
        assert_eq!(E5_SMALL_FILES[1].name, "model_quantized.onnx");
        assert_eq!(E5_SMALL_FILES[1].size, 118_308_185);
        assert_eq!(
            E5_SMALL_FILES[1].sha256,
            "f80102d3f2a1229f387d3c81909990d8945513e347b0eab049f7de3c6f98c193"
        );
        for file in &E5_SMALL_FILES {
            assert!(
                file.url_path.starts_with(&format!(
                    "/Xenova/multilingual-e5-small/resolve/{REVISION}/"
                )),
                "{}",
                file.url_path
            );
            assert!(file.url_path.ends_with(file.repo_path), "{}", file.url_path);
        }
    }

    #[test]
    fn install_from_dir_reads_the_repository_layout() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        std::fs::create_dir_all(source.join("onnx")).unwrap();
        std::fs::write(source.join("tokenizer.json"), "tok").unwrap();
        std::fs::write(source.join("onnx/model_quantized.onnx"), "weights").unwrap();
        let files = [
            manifest("tokenizer.json", "/unused", "tok"),
            ModelFile {
                name: "model_quantized.onnx",
                url_path: "/unused",
                repo_path: "onnx/model_quantized.onnx",
                size: "weights".len() as u64,
                sha256: Box::leak(hex(&Sha256::digest(b"weights")).into_boxed_str()),
            },
        ];

        install_from_dir(&source, &target, &files, &mut |_| {}).unwrap();

        assert_eq!(
            std::fs::read_to_string(target.join("tokenizer.json")).unwrap(),
            "tok"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("model_quantized.onnx")).unwrap(),
            "weights"
        );
    }
}
