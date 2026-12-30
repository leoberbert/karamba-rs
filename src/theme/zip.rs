//! Minimal read-only ZIP reader for `.skz` themes (stored and deflated entries).

struct Entry {
    name: String,
    method: u16,
    comp_size: usize,
    size: usize,
    local_offset: usize,
}

pub struct Archive {
    data: Vec<u8>,
    entries: Vec<Entry>,
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

impl Archive {
    pub fn parse(data: Vec<u8>) -> Result<Self, String> {
        let entries = Self::central_directory(&data).ok_or("not a valid zip archive")?;
        Ok(Self { data, entries })
    }

    fn central_directory(d: &[u8]) -> Option<Vec<Entry>> {
        let min = d.len().checked_sub(22)?;
        let low = min.saturating_sub(0xFFFF);
        let eocd = (low..=min)
            .rev()
            .find(|&i| u32_at(d, i) == Some(0x0605_4b50))?;
        let count = u16_at(d, eocd + 10)? as usize;
        let mut off = u32_at(d, eocd + 16)? as usize;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            if u32_at(d, off)? != 0x0201_4b50 {
                return None;
            }
            let name_len = u16_at(d, off + 28)? as usize;
            let extra_len = u16_at(d, off + 30)? as usize;
            let comment_len = u16_at(d, off + 32)? as usize;
            let name = d.get(off + 46..off + 46 + name_len)?;
            entries.push(Entry {
                name: String::from_utf8_lossy(name).into_owned(),
                method: u16_at(d, off + 10)?,
                comp_size: u32_at(d, off + 20)? as usize,
                size: u32_at(d, off + 24)? as usize,
                local_offset: u32_at(d, off + 42)? as usize,
            });
            off += 46 + name_len + extra_len + comment_len;
        }
        Some(entries)
    }

    pub fn names(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.name.clone()).collect()
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let name = name.trim_start_matches("./");
        let e = self.entries.iter().find(|e| e.name == name)?;
        let d = &self.data;
        if u32_at(d, e.local_offset)? != 0x0403_4b50 {
            return None;
        }
        let start = e.local_offset
            + 30
            + u16_at(d, e.local_offset + 26)? as usize
            + u16_at(d, e.local_offset + 28)? as usize;
        let raw = d.get(start..start.checked_add(e.comp_size)?)?;
        match e.method {
            0 => Some(raw.to_vec()),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(raw, e.size.max(1) * 2 + 1024)
                .ok(),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a zip with one stored and one deflated entry.
    fn sample() -> Vec<u8> {
        let files: [(&str, &[u8], bool); 2] = [
            ("a.theme", b"karamba w=10 h=10", false),
            ("pics/b.txt", b"hello hello hello hello", true),
        ];
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, body, deflate) in files {
            let data = if deflate {
                miniz_oxide::deflate::compress_to_vec(body, 6)
            } else {
                body.to_vec()
            };
            let offset = out.len() as u32;
            let method: u16 = if deflate { 8 } else { 0 };
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0]);
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 8]); // time, date, crc
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 8]);
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 12]); // extra, comment, disk, attrs
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn reads_stored_and_deflated_entries() {
        let z = Archive::parse(sample()).unwrap();
        assert_eq!(z.names(), vec!["a.theme", "pics/b.txt"]);
        assert_eq!(z.read("a.theme").unwrap(), b"karamba w=10 h=10");
        assert_eq!(z.read("./pics/b.txt").unwrap(), b"hello hello hello hello");
        assert!(z.read("missing").is_none());
        assert!(Archive::parse(b"garbage".to_vec()).is_err());
    }
}
