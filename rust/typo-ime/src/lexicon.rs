//! The Mozc dictionary and connection costs in one read-only file that is memory-mapped, so the
//! keyboard extension keeps its pages clean and out of its memory footprint, which iOS limits.
//!
//! Layout, little-endian, every section 8-byte aligned:
//! - header: magic, version, counts, then (offset, length) for each section
//! - readings: an fst map from each reading to its index in byte order
//! - starts: u32 per reading plus one, the reading's first entry
//! - entries: 12-byte records (surface offset u32, surface length u16, lid u16, rid u16, cost u16)
//! - surfaces: UTF-8 surfaces, each stored once
//! - core: an fst set of the readings whose cheapest entry costs at most the core cost
//! - connection: i16 costs, matrix_size × matrix_size, indexed [prev rid][next lid]

mod build;

use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use fst::raw::{CompiledAddr, Fst, Node, Output};
use memmap2::Mmap;

pub use build::{Summary, build};

const MAGIC: &[u8; 8] = b"TYPOLEX1";
/// 2 keeps every entry of a reading; files of 1 kept the cheapest 8, which leaves the open list
/// short, so they are refused and `just lexicon` builds the file again whatever its time.
const VERSION: u64 = 2;
const SECTIONS: usize = 6;
const HEADER_LEN: usize = 48 + 16 * SECTIONS;
const RECORD_LEN: usize = 12;
/// Entries kept per reading, the cheapest first: every one, so the open candidate list can offer
/// every spelling of a reading. Word search reads only the cheapest few (decoder.rs).
pub const MAX_ENTRIES_PER_READING: usize = usize::MAX;
/// The core cost baked into the file, DecoderParams' default.
pub const CORE_COST: u16 = 6000;
/// 名詞,一般, the part of speech of a word the dictionary lacks.
pub const UNKNOWN_ID: u16 = 1851;

#[derive(Clone, Copy)]
enum Section {
    Readings,
    Starts,
    Entries,
    Surfaces,
    Core,
    Connection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    pub surface: &'a str,
    pub lid: u16,
    pub rid: u16,
    pub cost: u16,
}

/// A section of the mapped file, which the fst reads in place.
#[derive(Clone)]
pub struct Mapped {
    map: Arc<Mmap>,
    range: Range<usize>,
}

impl Mapped {
    pub(crate) fn new(map: Arc<Mmap>, range: Range<usize>) -> Self {
        Mapped { map, range }
    }
}

impl AsRef<[u8]> for Mapped {
    fn as_ref(&self) -> &[u8] {
        &self.map[self.range.clone()]
    }
}

pub struct Lexicon {
    map: Arc<Mmap>,
    readings: fst::Map<Mapped>,
    core: Fst<Mapped>,
    starts: Range<usize>,
    entries: Range<usize>,
    surfaces: Range<usize>,
    connection: Range<usize>,
    pub reading_count: usize,
    pub entry_count: usize,
    pub core_max_cost: u16,
    pub matrix_size: usize,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

/// The readings whose cheapest entry costs at most some limit: the vocabulary corrections may
/// use. The file holds the set for CORE_COST; another limit builds its own in memory.
pub enum Core {
    Baked,
    Built(Fst<Vec<u8>>),
}

/// A set of readings to ask prefix questions of.
#[derive(Clone, Copy)]
pub enum Readings<'a> {
    Mapped(&'a Fst<Mapped>),
    Built(&'a Fst<Vec<u8>>),
}

/// Where a prefix leads in a set of readings. Search grows readings a kana at a time, so it
/// follows each from where its prefix led rather than from the root.
///
/// In the readings map a prefix is also an identity: two prefixes that reached the same node
/// with the same output would give their common completions the same index, and every node has
/// a completion, so no two prefixes share both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Prefix {
    addr: CompiledAddr,
    /// The outputs summed so far, which end in a reading's index in the readings map.
    out: u64,
}

impl Readings<'_> {
    pub fn root(&self) -> Prefix {
        let addr = match self {
            Readings::Mapped(fst) => fst.root().addr(),
            Readings::Built(fst) => fst.root().addr(),
        };
        Prefix { addr, out: 0 }
    }

    /// Where `text` leads from `at`, if some reading goes on that way. A minimal fst has no dead
    /// states, so every path that exists reaches a reading.
    pub fn follow(&self, at: Prefix, text: &str) -> Option<Prefix> {
        match self {
            Readings::Mapped(fst) => walk(fst, at, text.as_bytes()),
            Readings::Built(fst) => walk(fst, at, text.as_bytes()),
        }
    }

    /// Where each of `chars` leads from `at`, by the characters' order in the set.
    pub fn follow_chars(&self, at: Prefix, chars: &CharSet, found: &mut Vec<Option<Prefix>>) {
        match self {
            Readings::Mapped(fst) => follow_chars(fst, at, chars, found),
            Readings::Built(fst) => follow_chars(fst, at, chars, found),
        }
    }

    /// The value of the reading that ends at `at`, if one does.
    pub fn value_at(&self, at: Prefix) -> Option<u64> {
        match self {
            Readings::Mapped(fst) => value_at(fst, at),
            Readings::Built(fst) => value_at(fst, at),
        }
    }
}

fn value_at<D: AsRef<[u8]>>(fst: &Fst<D>, at: Prefix) -> Option<u64> {
    let node = fst.node(at.addr);
    node.is_final()
        .then(|| Output::new(at.out).cat(node.final_output()).value())
}

/// Characters grouped by their UTF-8 bytes but the last. Kana share those, so following a set
/// of them decodes the nodes on the way once per group rather than once per character.
pub struct CharSet {
    len: usize,
    /// Leading bytes in byte order.
    leads: Vec<Lead>,
}

/// Leading bytes and the characters that start with them, as (index in the set, last byte).
type Lead = (Vec<u8>, Vec<(usize, u8)>);

impl CharSet {
    pub fn new(chars: &[char]) -> Self {
        let mut leads: Vec<Lead> = Vec::new();
        for (i, ch) in chars.iter().enumerate() {
            let mut buf = [0u8; 4];
            let bytes = ch.encode_utf8(&mut buf).as_bytes();
            let (lead, last) = bytes.split_at(bytes.len() - 1);
            match leads.iter_mut().find(|(l, _)| l == lead) {
                Some((_, lasts)) => lasts.push((i, last[0])),
                None => leads.push((lead.to_vec(), vec![(i, last[0])])),
            }
        }
        leads.sort_by(|a, b| a.0.cmp(&b.0));
        CharSet {
            len: chars.len(),
            leads,
        }
    }
}

fn walk<D: AsRef<[u8]>>(fst: &Fst<D>, at: Prefix, bytes: &[u8]) -> Option<Prefix> {
    let (mut addr, mut out) = (at.addr, Output::new(at.out));
    for &byte in bytes {
        let node = fst.node(addr);
        let transition = node.transition(node.find_input(byte)?);
        (addr, out) = (transition.addr, out.cat(transition.out));
    }
    Some(Prefix {
        addr,
        out: out.value(),
    })
}

fn follow_chars<D: AsRef<[u8]>>(
    fst: &Fst<D>,
    at: Prefix,
    chars: &CharSet,
    found: &mut Vec<Option<Prefix>>,
) {
    found.clear();
    found.resize(chars.len, None);
    // The nodes after each byte of the last lead, which the next lead in byte order shares a
    // start with.
    let mut path: Vec<(u8, Option<(Node<'_>, Output)>)> = Vec::with_capacity(3);
    let start = (fst.node(at.addr), Output::new(at.out));
    for (lead, lasts) in &chars.leads {
        let shared = path
            .iter()
            .zip(lead)
            .take_while(|((b, _), l)| b == *l)
            .count();
        path.truncate(shared);
        for &byte in &lead[shared..] {
            let from = path.last().map_or(Some(start), |&(_, at)| at);
            let next = from.and_then(|(node, out)| {
                let transition = node.transition(node.find_input(byte)?);
                Some((fst.node(transition.addr), out.cat(transition.out)))
            });
            path.push((byte, next));
        }
        let Some((node, out)) = path.last().map_or(Some(start), |&(_, at)| at) else {
            continue;
        };
        for &(i, last) in lasts {
            if let Some(t) = node.find_input(last) {
                let transition = node.transition(t);
                found[i] = Some(Prefix {
                    addr: transition.addr,
                    out: out.cat(transition.out).value(),
                });
            }
        }
    }
}

impl Lexicon {
    pub fn open(path: &Path) -> io::Result<Self> {
        // SAFETY: the file is written once by `build` and only read afterwards.
        let map = Arc::new(unsafe { Mmap::map(&File::open(path)?)? });
        if map.len() < HEADER_LEN || &map[..8] != MAGIC || u64_at(&map, 8) != VERSION {
            return Err(invalid(
                "not a lexicon file of this version; run `just lexicon` to build it again",
            ));
        }
        let section = |s: Section| -> io::Result<Range<usize>> {
            let at = 48 + 16 * s as usize;
            let (offset, len) = (u64_at(&map, at) as usize, u64_at(&map, at + 8) as usize);
            match offset.checked_add(len) {
                Some(end) if end <= map.len() => Ok(offset..end),
                _ => Err(invalid("section past the end of the file")),
            }
        };
        let mapped = |s: Section| {
            section(s).map(|range| Mapped {
                map: map.clone(),
                range,
            })
        };
        let fst_error = |e: fst::Error| invalid(&e.to_string());
        let lexicon = Lexicon {
            readings: fst::Map::new(mapped(Section::Readings)?).map_err(fst_error)?,
            core: Fst::new(mapped(Section::Core)?).map_err(fst_error)?,
            starts: section(Section::Starts)?,
            entries: section(Section::Entries)?,
            surfaces: section(Section::Surfaces)?,
            connection: section(Section::Connection)?,
            reading_count: u64_at(&map, 16) as usize,
            entry_count: u64_at(&map, 24) as usize,
            core_max_cost: u64_at(&map, 32) as u16,
            matrix_size: u64_at(&map, 40) as usize,
            map,
        };
        let sizes_agree = lexicon.readings.len() == lexicon.reading_count
            && lexicon.starts.len() == 4 * (lexicon.reading_count + 1)
            && lexicon.entries.len() == RECORD_LEN * lexicon.entry_count
            && lexicon.connection.len() == 2 * lexicon.matrix_size * lexicon.matrix_size;
        if !sizes_agree {
            return Err(invalid("section sizes disagree with the header"));
        }
        Ok(lexicon)
    }

    fn u16_at(&self, offset: usize) -> u16 {
        u16::from_le_bytes(self.map[offset..offset + 2].try_into().unwrap())
    }

    fn u32_at(&self, offset: usize) -> u32 {
        u32::from_le_bytes(self.map[offset..offset + 4].try_into().unwrap())
    }

    fn entry(&self, index: usize) -> Entry<'_> {
        let at = self.entries.start + RECORD_LEN * index;
        let offset = self.surfaces.start + self.u32_at(at) as usize;
        let len = self.u16_at(at + 4) as usize;
        Entry {
            surface: std::str::from_utf8(&self.map[offset..offset + len])
                .expect("surfaces are UTF-8"),
            lid: self.u16_at(at + 6),
            rid: self.u16_at(at + 8),
            cost: self.u16_at(at + 10),
        }
    }

    fn entries_of(&self, reading_index: usize) -> impl Iterator<Item = Entry<'_>> {
        let at = self.starts.start + 4 * reading_index;
        let (start, end) = (self.u32_at(at) as usize, self.u32_at(at + 4) as usize);
        (start..end).map(|index| self.entry(index))
    }

    /// The entries for a reading, cheapest first, by first appearance in the dictionary on a tie.
    pub fn lookup(&self, reading: &str) -> impl Iterator<Item = Entry<'_>> {
        let index = self.readings.get(reading).map(|i| i as usize);
        index.into_iter().flat_map(|i| self.entries_of(i))
    }

    /// The entries for the reading that ends at `at`, a prefix followed in `all()`.
    pub fn entries_at(&self, at: Prefix) -> impl Iterator<Item = Entry<'_>> {
        let index = value_at(self.readings.as_fst(), at).map(|i| i as usize);
        index.into_iter().flat_map(|i| self.entries_of(i))
    }

    pub fn all(&self) -> Readings<'_> {
        Readings::Mapped(self.readings.as_fst())
    }

    pub fn core<'a>(&'a self, core: &'a Core) -> Readings<'a> {
        match core {
            Core::Baked => Readings::Mapped(&self.core),
            Core::Built(fst) => Readings::Built(fst),
        }
    }

    /// The core readings for `max_cost`, built by a pass over every reading unless the file
    /// already holds them.
    pub fn core_for(&self, max_cost: u16) -> Core {
        if max_cost == self.core_max_cost {
            return Core::Baked;
        }
        let mut set = fst::SetBuilder::memory();
        self.for_each(|reading, entries| {
            if entries.next().is_some_and(|e| e.cost <= max_cost) {
                set.insert(reading.as_bytes())
                    .expect("readings stream in order");
            }
        });
        let bytes = set.into_inner().expect("an in-memory set builds");
        Core::Built(Fst::new(bytes).expect("a built set reads back"))
    }

    /// The cost of a word whose left id is `next_lid` following one whose right id is `prev_rid`.
    #[inline]
    pub fn transition(&self, prev_rid: u16, next_lid: u16) -> i16 {
        let at =
            self.connection.start + 2 * (prev_rid as usize * self.matrix_size + next_lid as usize);
        i16::from_le_bytes([self.map[at], self.map[at + 1]])
    }

    /// Every reading in byte order with its entries.
    pub fn for_each(&self, mut visit: impl FnMut(&str, &mut dyn Iterator<Item = Entry<'_>>)) {
        use fst::Streamer;
        let mut stream = self.readings.stream();
        while let Some((key, index)) = stream.next() {
            let reading = std::str::from_utf8(key).expect("readings are UTF-8");
            visit(reading, &mut self.entries_of(index as usize));
        }
    }

    /// Byte sizes of the sections, for reporting.
    pub fn section_sizes(&self) -> [(&'static str, usize); SECTIONS] {
        [
            ("readings", self.readings.as_fst().as_bytes().len()),
            ("starts", self.starts.len()),
            ("entries", self.entries.len()),
            ("surfaces", self.surfaces.len()),
            ("core", self.core.as_bytes().len()),
            ("connection", self.connection.len()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_of_the_version_that_kept_eight_entries_is_refused() {
        let dir = std::env::temp_dir().join(format!("typo-lexicon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.tlex");
        let mut header = vec![0u8; HEADER_LEN];
        header[..8].copy_from_slice(MAGIC);
        header[8..16].copy_from_slice(&1u64.to_le_bytes());
        std::fs::write(&path, &header).unwrap();
        let error = Lexicon::open(&path).err().unwrap();
        assert!(error.to_string().contains("just lexicon"), "{error}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
