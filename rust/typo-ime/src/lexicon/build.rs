use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use fst::{MapBuilder, SetBuilder};

use super::{HEADER_LEN, MAGIC, SECTIONS, Section, VERSION, invalid};

#[derive(Debug)]
pub struct Summary {
    pub reading_count: usize,
    pub entry_count: usize,
    pub core_count: usize,
    pub sections: [(&'static str, usize); SECTIONS],
    pub file_len: usize,
}

type Key = (String, u16, u16);

/// One reading's entries in the order Python's lexicon keeps them: by first appearance, with a
/// later duplicate only lowering the cost in place.
#[derive(Default)]
struct Bucket {
    entries: Vec<(Key, u16)>,
    positions: HashMap<Key, usize>,
}

fn number<T: std::str::FromStr>(field: &str) -> io::Result<T> {
    field
        .parse()
        .map_err(|_| invalid(&format!("not a number: {field}")))
}

fn read_dictionary(mozc_dir: &Path) -> io::Result<HashMap<String, Bucket>> {
    let mut paths: Vec<_> = fs::read_dir(mozc_dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<_>>()?;
    paths.retain(|p| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        name.starts_with("dictionary0") && name.ends_with(".txt")
    });
    paths.sort();
    let mut grouped: HashMap<String, Bucket> = HashMap::new();
    for path in paths {
        for line in fs::read_to_string(path)?.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            let [reading, lid, rid, cost, surface, ..] = fields[..] else {
                return Err(invalid(&format!("short line: {line}")));
            };
            let key = (surface.to_owned(), number(lid)?, number(rid)?);
            let cost: u16 = number(cost)?;
            let bucket = grouped.entry(reading.to_owned()).or_default();
            match bucket.positions.get(&key) {
                Some(&at) => bucket.entries[at].1 = bucket.entries[at].1.min(cost),
                None => {
                    bucket.positions.insert(key.clone(), bucket.entries.len());
                    bucket.entries.push((key, cost));
                }
            }
        }
    }
    Ok(grouped)
}

fn read_connection(path: &Path) -> io::Result<(usize, Vec<i16>)> {
    let text = fs::read_to_string(path)?;
    let mut values = text.split_ascii_whitespace();
    let size: usize = number(
        values
            .next()
            .ok_or_else(|| invalid("empty connection file"))?,
    )?;
    let costs = values.map(number::<i16>).collect::<io::Result<Vec<_>>>()?;
    if costs.len() != size * size {
        return Err(invalid("connection costs do not fill the matrix"));
    }
    Ok((size, costs))
}

fn pad(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(8), 0);
}

/// Writes the lexicon file from the Mozc dictionary text, keeping at most `max_entries` per
/// reading, and indexing as core the readings whose cheapest entry costs at most `core_max_cost`.
pub fn build(
    mozc_dir: &Path,
    out: &Path,
    max_entries: usize,
    core_max_cost: u16,
) -> io::Result<Summary> {
    let grouped = read_dictionary(mozc_dir)?;
    let (matrix_size, connection) =
        read_connection(&mozc_dir.join("connection_single_column.txt"))?;

    let mut readings: Vec<(&String, Vec<(Key, u16)>)> = grouped
        .iter()
        .map(|(reading, bucket)| {
            let mut entries = bucket.entries.clone();
            entries.sort_by_key(|&(_, cost)| cost);
            entries.truncate(max_entries);
            (reading, entries)
        })
        .collect();
    readings.sort_by(|a, b| a.0.cmp(b.0));

    let mut map = MapBuilder::memory();
    let mut core = SetBuilder::memory();
    let mut starts = Vec::with_capacity(4 * (readings.len() + 1));
    let mut records = Vec::new();
    let mut surfaces = Vec::new();
    let mut surface_at: HashMap<&str, u32> = HashMap::new();
    let (mut entry_count, mut core_count) = (0usize, 0usize);
    for (index, (reading, entries)) in readings.iter().enumerate() {
        map.insert(reading.as_bytes(), index as u64)
            .map_err(|e| invalid(&e.to_string()))?;
        if entries[0].1 <= core_max_cost {
            core.insert(reading.as_bytes())
                .map_err(|e| invalid(&e.to_string()))?;
            core_count += 1;
        }
        starts.extend_from_slice(&(entry_count as u32).to_le_bytes());
        for ((surface, lid, rid), cost) in entries {
            let offset = *surface_at.entry(surface.as_str()).or_insert_with(|| {
                surfaces.extend_from_slice(surface.as_bytes());
                (surfaces.len() - surface.len()) as u32
            });
            records.extend_from_slice(&offset.to_le_bytes());
            records.extend_from_slice(&(surface.len() as u16).to_le_bytes());
            for value in [*lid, *rid, *cost] {
                records.extend_from_slice(&value.to_le_bytes());
            }
            entry_count += 1;
        }
    }
    starts.extend_from_slice(&(entry_count as u32).to_le_bytes());
    let map = map.into_inner().map_err(|e| invalid(&e.to_string()))?;
    let core = core.into_inner().map_err(|e| invalid(&e.to_string()))?;
    let connection: Vec<u8> = connection.iter().flat_map(|c| c.to_le_bytes()).collect();

    let mut file = vec![0u8; HEADER_LEN];
    file[..8].copy_from_slice(MAGIC);
    for (at, value) in [
        VERSION,
        readings.len() as u64,
        entry_count as u64,
        core_max_cost as u64,
        matrix_size as u64,
    ]
    .into_iter()
    .enumerate()
    {
        file[8 + 8 * at..16 + 8 * at].copy_from_slice(&value.to_le_bytes());
    }
    let sections = [
        (Section::Readings, "readings", &map),
        (Section::Starts, "starts", &starts),
        (Section::Entries, "entries", &records),
        (Section::Surfaces, "surfaces", &surfaces),
        (Section::Core, "core", &core),
        (Section::Connection, "connection", &connection),
    ];
    let mut sizes = [("", 0); SECTIONS];
    for (section, name, bytes) in sections {
        pad(&mut file);
        let (at, offset) = (48 + 16 * section as usize, file.len() as u64);
        file[at..at + 8].copy_from_slice(&offset.to_le_bytes());
        file[at + 8..at + 16].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
        file.extend_from_slice(bytes);
        sizes[section as usize] = (name, bytes.len());
    }
    let mut written = fs::File::create(out)?;
    written.write_all(&file)?;
    Ok(Summary {
        reading_count: readings.len(),
        entry_count,
        core_count,
        sections: sizes,
        file_len: file.len(),
    })
}
