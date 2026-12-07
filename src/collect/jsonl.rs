use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Bytes { bytes: Vec<u8>, end: u64 },
    Large { start: u64, end: u64 },
}

impl Line {
    pub fn start(&self) -> u64 {
        match self {
            Line::Bytes { bytes, end } => end - bytes.len() as u64 - 1,
            Line::Large { start, .. } => *start,
        }
    }

    pub fn end(&self) -> u64 {
        match self {
            Line::Bytes { end, .. } => *end,
            Line::Large { end, .. } => *end,
        }
    }
}

pub struct JsonlReader {
    reader: BufReader<File>,
    path: PathBuf,
    position: u64,
    end: u64,
    in_memory: u64,
}

impl JsonlReader {
    pub fn open(path: &Path, from: u64, in_memory: u64) -> std::io::Result<JsonlReader> {
        let mut reader = BufReader::new(File::open(path)?);
        if from > 0 {
            reader.seek(SeekFrom::Start(from))?;
        }

        Ok(JsonlReader {
            reader,
            path: path.to_path_buf(),
            position: from,
            end: from,
            in_memory,
        })
    }

    pub fn end(&self) -> u64 {
        self.end
    }

    /// Returns the next `\n`-terminated non-blank line. A trailing partial line
    /// is left in the file: `end` stays at its start and a later run reads it.
    pub fn next_line(&mut self) -> std::io::Result<Option<Line>> {
        loop {
            let line_start = self.position;
            let mut bytes = Vec::new();
            let mut large = false;
            loop {
                let chunk = self.reader.fill_buf()?;
                if chunk.is_empty() {
                    if self.position != line_start {
                        self.reader.seek(SeekFrom::Start(line_start))?;
                        self.position = line_start;
                    }

                    return Ok(None);
                }
                if let Some(index) = chunk.iter().position(|byte| *byte == b'\n') {
                    if !large {
                        if bytes.len() + index <= self.in_memory as usize {
                            bytes.extend_from_slice(&chunk[..index]);
                        } else {
                            large = true;
                            bytes.clear();
                        }
                    }
                    self.reader.consume(index + 1);
                    self.position += (index + 1) as u64;
                    self.end = self.position;
                    if large {
                        return Ok(Some(Line::Large {
                            start: line_start,
                            end: self.position,
                        }));
                    }
                    if bytes.is_empty() {
                        break;
                    }

                    return Ok(Some(Line::Bytes {
                        bytes,
                        end: self.position,
                    }));
                }
                if !large {
                    if bytes.len() + chunk.len() <= self.in_memory as usize {
                        bytes.extend_from_slice(chunk);
                    } else {
                        large = true;
                        bytes.clear();
                    }
                }
                let length = chunk.len();
                self.reader.consume(length);
                self.position += length as u64;
            }
        }
    }

    pub fn parse<T: DeserializeOwned>(&self, line: &Line) -> serde_json::Result<T> {
        match line {
            Line::Bytes { bytes, .. } => serde_json::from_slice(bytes),
            Line::Large { start, end } => {
                let mut file = File::open(&self.path).map_err(serde_json::Error::io)?;
                file.seek(SeekFrom::Start(*start))
                    .map_err(serde_json::Error::io)?;
                let length = end.saturating_sub(*start).saturating_sub(1);

                serde_json::from_reader(BufReader::new(file.take(length)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;

    use super::*;

    fn write(path: &std::path::Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn bytes(line: &Line) -> &[u8] {
        match line {
            Line::Bytes { bytes, .. } => bytes,
            Line::Large { .. } => panic!("expected a buffered line"),
        }
    }

    fn temp_path(name: &str) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(name);

        (temp, path)
    }

    #[test]
    fn reads_only_complete_lines() {
        let (_temp, path) = temp_path("s.jsonl");
        write(&path, "a\nb\npartial");
        let mut reader = JsonlReader::open(&path, 0, 1024).unwrap();

        let first = reader.next_line().unwrap().unwrap();
        assert_eq!(bytes(&first), b"a");
        let second = reader.next_line().unwrap().unwrap();
        assert_eq!(bytes(&second), b"b");
        assert!(reader.next_line().unwrap().is_none());
        assert_eq!(reader.end(), 4);
    }

    #[test]
    fn resumes_from_an_offset() {
        let (_temp, path) = temp_path("s.jsonl");
        write(&path, "aa\nbb\n");
        let mut reader = JsonlReader::open(&path, 3, 1024).unwrap();

        let line = reader.next_line().unwrap().unwrap();

        assert_eq!(bytes(&line), b"bb");
        assert_eq!(reader.end(), 6);
    }

    #[test]
    fn blank_lines_are_skipped() {
        let (_temp, path) = temp_path("s.jsonl");
        write(&path, "\n\na\n\n");
        let mut reader = JsonlReader::open(&path, 0, 1024).unwrap();

        let line = reader.next_line().unwrap().unwrap();

        assert_eq!(bytes(&line), b"a");
        assert!(reader.next_line().unwrap().is_none());
        assert_eq!(reader.end(), 5);
    }

    #[test]
    fn long_line_is_returned_as_a_range() {
        let (_temp, path) = temp_path("s.jsonl");
        let long = "x".repeat(100);
        write(&path, &format!("{long}\nsecond\n"));
        let mut reader = JsonlReader::open(&path, 0, 16).unwrap();

        let line = reader.next_line().unwrap().unwrap();
        assert_eq!(line, Line::Large { start: 0, end: 101 });
        let next = reader.next_line().unwrap().unwrap();
        assert_eq!(bytes(&next), b"second");
    }

    #[test]
    fn large_line_parses_from_the_file() {
        let (_temp, path) = temp_path("s.jsonl");
        let long = format!("{{\"text\":\"{}\"}}", "x".repeat(100));
        write(&path, &format!("{long}\n"));
        let mut reader = JsonlReader::open(&path, 0, 16).unwrap();
        let line = reader.next_line().unwrap().unwrap();
        assert!(matches!(line, Line::Large { .. }));

        let parsed: serde_json::Value = reader.parse(&line).unwrap();
        let direct: serde_json::Value = serde_json::from_str(&long).unwrap();

        assert_eq!(parsed, direct);
    }
}
