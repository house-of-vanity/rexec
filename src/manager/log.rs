use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

#[derive(Clone, Default)]
pub(super) struct Entry {
    pub error: bool,
    pub text: String,
}

#[derive(Default)]
pub(super) struct Log {
    file: Option<BufWriter<File>>,
    ends: Vec<u64>,
    tail: VecDeque<Entry>,
    partial: [Option<Entry>; 2],
}
pub(super) const TAIL_LINES: usize = 5;

impl Log {
    pub fn push(&mut self, stderr: bool, text: String, partial: bool) -> io::Result<()> {
        let entry = Entry {
            error: stderr,
            text: crate::terminal::clean(&text),
        };
        let slot = usize::from(stderr);
        if partial {
            self.partial[slot] = Some(entry);
            return Ok(());
        }
        self.partial[slot] = None;
        if self.file.is_none() {
            self.file = Some(BufWriter::new(tempfile::tempfile()?));
        }
        let f = self.file.as_mut().unwrap();
        let start = self.ends.last().copied().unwrap_or(0);
        f.write_all(&[stderr as u8])?;
        f.write_all(entry.text.as_bytes())?;
        self.ends.push(start + 1 + entry.text.len() as u64);
        if self.tail.len() == TAIL_LINES {
            self.tail.pop_front();
        }
        self.tail.push_back(entry);
        Ok(())
    }
    pub fn tail(&self, height: usize) -> impl Iterator<Item = &Entry> {
        let count = self.tail.len() + self.partial.iter().flatten().count();
        self.tail
            .iter()
            .chain(self.partial.iter().flatten())
            .skip(count.saturating_sub(height.min(TAIL_LINES)))
    }
    pub fn len(&self) -> usize {
        self.ends.len() + self.partial.iter().flatten().count()
    }
    pub fn page(&mut self, start: usize, height: usize) -> io::Result<Vec<Entry>> {
        let mut lines = Vec::new();
        let first = start.min(self.ends.len());
        let mut pos = if first == 0 { 0 } else { self.ends[first - 1] };
        if let Some(writer) = &mut self.file {
            writer.flush()?;
            let f = writer.get_mut();
            f.seek(SeekFrom::Start(pos))?;
            let mut reader = BufReader::new(&mut *f);
            for &end in self.ends.iter().skip(first).take(height) {
                let mut data = vec![0; (end - pos) as usize];
                reader.read_exact(&mut data)?;
                lines.push(Entry {
                    error: data[0] != 0,
                    text: String::from_utf8_lossy(&data[1..]).into_owned(),
                });
                pos = end;
            }
            f.seek(SeekFrom::End(0))?;
        }
        lines.extend(
            self.partial
                .iter()
                .flatten()
                .skip(start.saturating_sub(self.ends.len()))
                .take(height - lines.len())
                .cloned(),
        );
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsing_then_appending_preserves_history_and_replaces_partial_lines() {
        let mut log = Log::default();
        log.push(false, "first".into(), false).unwrap();
        log.push(true, "second".into(), false).unwrap();
        log.push(false, "pass".into(), true).unwrap();
        log.push(false, "password?".into(), true).unwrap();
        assert_eq!(log.len(), 3);
        assert_eq!(log.page(0, 1).unwrap()[0].text, "first");
        log.push(false, "password? (done)".into(), false).unwrap();
        let history = log.page(0, 8).unwrap();
        assert_eq!(history.len(), 3);
        assert!(history[1].error);
        assert_eq!(history[2].text, "password? (done)");
        assert_eq!(log.tail(2).next().unwrap().text, "second");
    }
}
