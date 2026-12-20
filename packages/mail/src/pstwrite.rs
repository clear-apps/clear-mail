//! Writes Outlook data files (.pst, Unicode format) from scratch, following [MS-PST]:
//! NDB (blocks, data trees, subnodes, node / block B-trees, allocation maps), LTP (heap-on-node,
//! BTH, property and table contexts) and the messaging layer (message store, the mandatory
//! folders and table templates, folders, messages with recipients and attachments).
//! Used for "Export to Outlook (.pst)". Checked by reading the result back with this crate's
//! reader, Microsoft's outlook-pst crate and Outlook itself.
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

const PAGE: u64 = 512;
const AMAP_FIRST: u64 = 0x4400;
const AMAP_DATA: u64 = 496 * 8 * 64;
const MAX_BLOCK: usize = 8176;
const MAX_HEAP_ITEM: usize = 3580;

// ── CRC / signature ([MS-PST] 5.3, 5.5) ───────────────────────────────────

fn crc_table() -> &'static [u32; 256] {
    static T: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    })
}

pub fn crc(data: &[u8]) -> u32 {
    let t = crc_table();
    data.iter().fold(0u32, |c, &b| t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

fn sig(ib: u64, bid: u64) -> u16 {
    let v = (ib as u32) ^ (bid as u32);
    ((v >> 16) as u16) ^ (v as u16)
}

// ── property values ───────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum PV {
    I32(i32),
    Bool(bool),
    I64(i64),
    /// Unix seconds.
    Time(i64),
    Str(String),
    Bin(Vec<u8>),
}

impl PV {
    fn ty(&self) -> u16 {
        match self {
            PV::I32(_) => 0x0003,
            PV::Bool(_) => 0x000B,
            PV::I64(_) => 0x0014,
            PV::Time(_) => 0x0040,
            PV::Str(_) => 0x001F,
            PV::Bin(_) => 0x0102,
        }
    }
    /// Bytes stored outside the record (variable size and 8-byte values).
    fn external(&self) -> Option<Vec<u8>> {
        match self {
            PV::I64(v) => Some(v.to_le_bytes().to_vec()),
            PV::Time(t) => Some(filetime(*t).to_le_bytes().to_vec()),
            PV::Str(s) => Some(s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()),
            PV::Bin(b) => Some(b.clone()),
            _ => None,
        }
    }
    fn inline(&self) -> u32 {
        match self {
            PV::I32(v) => *v as u32,
            PV::Bool(b) => *b as u32,
            _ => 0,
        }
    }
}

fn filetime(unix: i64) -> i64 {
    (unix + 11_644_473_600) * 10_000_000
}

// ── subnodes (built per node, written by the NDB layer) ────────────────────

struct Sub {
    nid: u32,
    blocks: Vec<Vec<u8>>,
    children: Vec<Sub>,
}

#[derive(Default)]
struct Subs {
    list: Vec<Sub>,
    next: u32,
}

impl Subs {
    /// A large value as an LTP subnode (NID_TYPE_LTP); returns its NID.
    fn value(&mut self, data: Vec<u8>) -> u32 {
        self.next += 1;
        let nid = (self.next << 5) | 0x1F;
        self.list.push(Sub { nid, blocks: split(&data), children: vec![] });
        nid
    }
}

fn split(data: &[u8]) -> Vec<Vec<u8>> {
    if data.is_empty() {
        return vec![];
    }
    data.chunks(MAX_BLOCK).map(|c| c.to_vec()).collect()
}

// ── LTP: heap-on-node ─────────────────────────────────────────────────────

struct Heap {
    sig: u8,
    blocks: Vec<Vec<Vec<u8>>>,
}

fn header_len(block: usize) -> usize {
    match block {
        0 => 12,
        b if b % 128 == 8 => 66,
        _ => 2,
    }
}

impl Heap {
    fn new(sig: u8) -> Heap {
        Heap { sig, blocks: vec![vec![]] }
    }
    fn used(&self, b: usize, extra_items: usize, extra_bytes: usize) -> usize {
        let items = &self.blocks[b];
        let data: usize = items.iter().map(|i| i.len()).sum::<usize>() + extra_bytes;
        let n = items.len() + extra_items;
        let start = header_len(b) + data;
        start + (start & 1) + 4 + 2 * (n + 1)
    }
    fn alloc(&mut self, data: &[u8]) -> u32 {
        debug_assert!(data.len() <= MAX_HEAP_ITEM);
        let mut b = self.blocks.len() - 1;
        if self.used(b, 1, data.len()) > MAX_BLOCK {
            self.blocks.push(vec![]);
            b += 1;
        }
        self.blocks[b].push(data.to_vec());
        ((b as u32) << 16) | ((self.blocks[b].len() as u32) << 5)
    }
    fn fill_level(free: usize) -> u8 {
        match free {
            f if f >= 3584 => 0,
            f if f >= 2560 => 1,
            f if f >= 2048 => 2,
            f if f >= 1792 => 3,
            f if f >= 1536 => 4,
            f if f >= 1280 => 5,
            f if f >= 1024 => 6,
            f if f >= 768 => 7,
            f if f >= 512 => 8,
            f if f >= 256 => 9,
            f if f >= 128 => 10,
            f if f >= 64 => 11,
            f if f >= 32 => 12,
            f if f >= 16 => 13,
            f if f >= 8 => 14,
            _ => 15,
        }
    }
    fn finish(self, user_root: u32) -> Vec<Vec<u8>> {
        let levels: Vec<u8> = (0..self.blocks.len()).map(|b| Heap::fill_level(MAX_BLOCK.saturating_sub(self.used(b, 0, 0)))).collect();
        let nibbles = |from: usize, count: usize| -> Vec<u8> {
            (0..count / 2).map(|k| levels.get(from + 2 * k).copied().unwrap_or(0) | (levels.get(from + 2 * k + 1).copied().unwrap_or(0) << 4)).collect()
        };
        let mut out = vec![];
        for (b, items) in self.blocks.iter().enumerate() {
            let hl = header_len(b);
            let mut blk = vec![0u8; hl];
            let mut offs = vec![];
            for it in items {
                offs.push(blk.len() as u16);
                blk.extend_from_slice(it);
            }
            offs.push(blk.len() as u16);
            if blk.len() & 1 == 1 {
                blk.push(0);
            }
            let ib_hnpm = blk.len() as u16;
            blk.extend_from_slice(&(items.len() as u16).to_le_bytes());
            blk.extend_from_slice(&0u16.to_le_bytes());
            for o in offs {
                blk.extend_from_slice(&o.to_le_bytes());
            }
            blk[0..2].copy_from_slice(&ib_hnpm.to_le_bytes());
            if b == 0 {
                blk[2] = 0xEC;
                blk[3] = self.sig;
                blk[4..8].copy_from_slice(&user_root.to_le_bytes());
                blk[8..12].copy_from_slice(&nibbles(0, 8));
            } else if hl == 66 {
                blk[2..66].copy_from_slice(&nibbles(b, 128));
            }
            out.push(blk);
        }
        // Outlook addresses multi-block node data by fixed block size: every block but the last
        // must be full (it shows an empty folder otherwise). Padding goes after the page map.
        let last = out.len() - 1;
        for blk in &mut out[..last] {
            blk.resize(MAX_BLOCK, 0);
        }
        out
    }

    /// A value in the heap, or in a subnode when it's too large; returns the HNID.
    fn value(&mut self, data: &[u8], subs: &mut Subs) -> u32 {
        if data.len() <= MAX_HEAP_ITEM {
            self.alloc(data)
        } else {
            subs.value(data.to_vec())
        }
    }

    /// BTH with records (key, data); returns the HID of its header.
    fn bth(&mut self, ck: usize, ce: usize, mut recs: Vec<(Vec<u8>, Vec<u8>)>) -> u32 {
        let num = |k: &Vec<u8>| k.iter().rev().fold(0u64, |a, &b| (a << 8) | b as u64);
        recs.sort_by_key(|r| num(&r.0));
        let mut level: Vec<(Vec<u8>, u32)> = vec![];
        let per = MAX_HEAP_ITEM / (ck + ce);
        for chunk in recs.chunks(per.max(1)) {
            let bytes: Vec<u8> = chunk.iter().flat_map(|(k, d)| k.iter().chain(d.iter()).copied()).collect();
            level.push((chunk[0].0.clone(), self.alloc(&bytes)));
        }
        let mut levels = 0u8;
        while level.len() > 1 {
            let per = MAX_HEAP_ITEM / (ck + 4);
            let mut next = vec![];
            for chunk in level.chunks(per) {
                let bytes: Vec<u8> = chunk.iter().flat_map(|(k, h)| k.iter().copied().chain(h.to_le_bytes())).collect();
                next.push((chunk[0].0.clone(), self.alloc(&bytes)));
            }
            level = next;
            levels += 1;
        }
        let root = level.first().map(|l| l.1).unwrap_or(0);
        let mut hdr = vec![0xB5, ck as u8, ce as u8, levels];
        hdr.extend_from_slice(&root.to_le_bytes());
        self.alloc(&hdr)
    }
}

/// Property context.
fn pc(props: &[(u16, PV)], subs: &mut Subs) -> Vec<Vec<u8>> {
    let mut h = Heap::new(0xBC);
    let mut recs = vec![];
    for (id, v) in props {
        let val = match v.external() {
            // An empty string / binary is left out: a zero-length heap item reads as a freed one.
            Some(bytes) if bytes.is_empty() => continue,
            Some(bytes) => h.value(&bytes, subs),
            None => v.inline(),
        };
        let mut d = v.ty().to_le_bytes().to_vec();
        d.extend_from_slice(&val.to_le_bytes());
        recs.push((id.to_le_bytes().to_vec(), d));
    }
    let root = h.bth(2, 6, recs);
    h.finish(root)
}

/// Table context: columns (tags) and rows (row id, values by tag).
fn tc(cols: &[u32], rows: &[(u32, Vec<(u32, PV)>)], subs: &mut Subs) -> Vec<Vec<u8>> {
    let size = |tag: u32| match tag & 0xFFFF {
        0x0014 | 0x0040 => 8,
        0x0002 => 2,
        0x000B => 1,
        _ => 4,
    };
    // Layout: row id, row version, then 8/4-byte, 2-byte, 1-byte columns, then the cell bitmap.
    let mut layout: Vec<u32> = vec![0x67F2_0003, 0x67F3_0003];
    let mut rest: Vec<u32> = cols.iter().copied().filter(|t| *t >> 16 != 0x67F2 && *t >> 16 != 0x67F3).collect();
    rest.sort_by_key(|t| (std::cmp::Reverse(size(*t)), *t));
    layout.extend(rest);
    let mut ib = HashMapLite::default();
    let (mut off, mut end4, mut end2) = (0usize, 0usize, 0usize);
    for (i, t) in layout.iter().enumerate() {
        let s = size(*t);
        ib.set(*t, off, s, i);
        off += s;
        if s >= 4 {
            end4 = off;
        }
        if s >= 2 {
            end2 = off;
        }
    }
    let end1 = off;
    let row_size = end1 + layout.len().div_ceil(8);
    let mut h = Heap::new(0x7C);
    // TCINFO first, like Outlook (its HID stays in block 0); filled in at the end.
    let info_len = 22 + 8 * layout.len();
    let info_hid = h.alloc(&vec![0u8; info_len]);
    let mut matrix = Vec::with_capacity(rows.len() * row_size);
    let mut index = vec![];
    for (ri, (rid, vals)) in rows.iter().enumerate() {
        let mut row = vec![0u8; row_size];
        let put = |tag: u32, v: &PV, row: &mut Vec<u8>, h: &mut Heap, subs: &mut Subs| {
            let Some((o, s, bit)) = ib.get(tag) else { return };
            let bytes: Vec<u8> = match v {
                PV::I64(_) | PV::Time(_) => v.external().unwrap(),
                PV::Str(_) | PV::Bin(_) => {
                    // An empty value is HNID 0 in a table (a zero-length heap item reads as "freed").
                    let ext = v.external().unwrap();
                    let hnid = if ext.is_empty() { 0 } else { h.value(&ext, subs) };
                    hnid.to_le_bytes().to_vec()
                }
                PV::Bool(b) => vec![*b as u8],
                PV::I32(x) => x.to_le_bytes().to_vec(),
            };
            row[o..o + s].copy_from_slice(&bytes[..s]);
            row[end1 + bit / 8] |= 0x80 >> (bit % 8);
        };
        put(0x67F2_0003, &PV::I32(*rid as i32), &mut row, &mut h, subs);
        put(0x67F3_0003, &PV::I32(1), &mut row, &mut h, subs);
        for (tag, v) in vals {
            if layout.contains(tag) {
                put(*tag, v, &mut row, &mut h, subs);
            }
        }
        matrix.extend_from_slice(&row);
        index.push((rid.to_le_bytes().to_vec(), (ri as u32).to_le_bytes().to_vec()));
    }
    let row_index = h.bth(4, 4, index);
    let rows_hnid = if rows.is_empty() {
        0
    } else if matrix.len() <= MAX_HEAP_ITEM {
        h.alloc(&matrix)
    } else {
        // Row matrix in a subnode: whole rows per block, every block but the last padded to the
        // full block size (Outlook shows an empty folder otherwise).
        let per = MAX_BLOCK / row_size;
        let mut blocks: Vec<Vec<u8>> = matrix.chunks(per * row_size).map(|c| c.to_vec()).collect();
        let last = blocks.len() - 1;
        for b in &mut blocks[..last] {
            b.resize(MAX_BLOCK, 0);
        }
        subs.next += 1;
        let nid = (subs.next << 5) | 0x1F;
        subs.list.push(Sub { nid, blocks, children: vec![] });
        nid
    };
    let mut info = vec![0x7C, layout.len() as u8];
    for v in [end4, end2, end1, row_size] {
        info.extend_from_slice(&(v as u16).to_le_bytes());
    }
    info.extend_from_slice(&row_index.to_le_bytes());
    info.extend_from_slice(&rows_hnid.to_le_bytes());
    info.extend_from_slice(&0u32.to_le_bytes());
    let mut sorted = layout.clone();
    sorted.sort();
    for t in sorted {
        let (o, s, bit) = ib.get(t).unwrap();
        info.extend_from_slice(&t.to_le_bytes());
        info.extend_from_slice(&(o as u16).to_le_bytes());
        info.push(s as u8);
        info.push(bit as u8);
    }
    debug_assert_eq!(info.len(), info_len);
    h.blocks[0][0] = info;
    h.finish(info_hid)
}

#[derive(Default)]
struct HashMapLite(Vec<(u32, usize, usize, usize)>);
impl HashMapLite {
    fn set(&mut self, t: u32, o: usize, s: usize, bit: usize) {
        self.0.push((t, o, s, bit));
    }
    fn get(&self, t: u32) -> Option<(usize, usize, usize)> {
        self.0.iter().find(|x| x.0 == t).map(|x| (x.1, x.2, x.3))
    }
}

// ── NDB writer ────────────────────────────────────────────────────────────

struct Ndb {
    f: BufWriter<File>,
    cursor: u64,
    next_bid: u64,
    next_page_bid: u64,
    bbt: Vec<(u64, u64, u16)>,
    /// One bitmap per AMap range (64-byte units).
    amaps: Vec<[u8; 496]>,
}

fn reserved_pages(i: u64) -> u64 {
    let mut n = 1;
    if i % 8 == 0 {
        n += 1;
        if i >= 128 && (i - 128) % 496 == 0 {
            n += 1;
        }
        if i >= 8192 && (i - 8192) % (496 * 64) == 0 {
            n += 1;
        }
    }
    n
}

impl Ndb {
    fn new(path: &Path) -> io::Result<Ndb> {
        let mut n = Ndb { f: BufWriter::new(File::create(path)?), cursor: AMAP_FIRST, next_bid: 4, next_page_bid: 0x10_0000, bbt: vec![], amaps: vec![] };
        n.ensure_amap(0);
        n.cursor = AMAP_FIRST + reserved_pages(0) * PAGE;
        Ok(n)
    }
    fn ensure_amap(&mut self, i: u64) {
        while self.amaps.len() as u64 <= i {
            let k = self.amaps.len() as u64;
            let mut bits = [0u8; 496];
            let units = reserved_pages(k) * PAGE / 64;
            for u in 0..units {
                bits[(u / 8) as usize] |= 0x80 >> (u % 8);
            }
            self.amaps.push(bits);
        }
    }
    fn alloc(&mut self, size: u64, align: u64) -> u64 {
        let mut ib = self.cursor.div_ceil(align) * align;
        loop {
            let i = (ib - AMAP_FIRST) / AMAP_DATA;
            let base = AMAP_FIRST + i * AMAP_DATA;
            let first = base + reserved_pages(i) * PAGE;
            if ib < first {
                ib = first.div_ceil(align) * align;
            }
            if ib + size > base + AMAP_DATA {
                ib = base + AMAP_DATA;
                continue;
            }
            self.ensure_amap(i);
            let start = (ib - base) / 64;
            for u in start..start + size.div_ceil(64) {
                self.amaps[i as usize][(u / 8) as usize] |= 0x80 >> (u % 8);
            }
            self.cursor = ib + size;
            return ib;
        }
    }
    fn put(&mut self, ib: u64, data: &[u8]) -> io::Result<()> {
        self.f.seek(SeekFrom::Start(ib))?;
        self.f.write_all(data)
    }
    fn block(&mut self, data: &[u8], internal: bool) -> io::Result<u64> {
        let bid = self.next_bid | if internal { 2 } else { 0 };
        self.next_bid += 4;
        let total = (data.len() as u64 + 16).div_ceil(64) * 64;
        let ib = self.alloc(total, 64);
        let mut b = data.to_vec();
        b.resize(total as usize - 16, 0);
        b.extend_from_slice(&(data.len() as u16).to_le_bytes());
        b.extend_from_slice(&sig(ib, bid).to_le_bytes());
        b.extend_from_slice(&crc(data).to_le_bytes());
        b.extend_from_slice(&bid.to_le_bytes());
        self.put(ib, &b)?;
        self.bbt.push((bid, ib, data.len() as u16));
        Ok(bid)
    }
    /// Data tree for a node: one block, XBLOCK or XXBLOCK. 0 when empty.
    fn data(&mut self, blocks: &[Vec<u8>]) -> io::Result<u64> {
        match blocks.len() {
            0 => Ok(0),
            1 => self.block(&blocks[0], false),
            _ => {
                let total: u64 = blocks.iter().map(|b| b.len() as u64).sum();
                let mut bids = vec![];
                for b in blocks {
                    bids.push(self.block(b, false)?);
                }
                const PER: usize = (MAX_BLOCK - 8) / 8;
                let x = |bids: &[u64], level: u8, total: u64, n: &mut Ndb| {
                    let mut d = vec![0x01, level];
                    d.extend_from_slice(&(bids.len() as u16).to_le_bytes());
                    d.extend_from_slice(&(total as u32).to_le_bytes());
                    for b in bids {
                        d.extend_from_slice(&b.to_le_bytes());
                    }
                    n.block(&d, true)
                };
                if bids.len() <= PER {
                    return x(&bids, 1, total, self);
                }
                let mut xb = vec![];
                for (ci, chunk) in bids.chunks(PER).enumerate() {
                    let t: u64 = blocks[ci * PER..ci * PER + chunk.len()].iter().map(|b| b.len() as u64).sum();
                    xb.push(x(chunk, 1, t, self)?);
                }
                x(&xb, 2, total, self)
            }
        }
    }
    /// Subnode tree (SLBLOCK / SIBLOCK). 0 when empty.
    fn subs(&mut self, list: &[Sub]) -> io::Result<u64> {
        if list.is_empty() {
            return Ok(0);
        }
        let mut entries = vec![];
        for s in list {
            let d = self.data(&s.blocks)?;
            let c = self.subs(&s.children)?;
            entries.push((s.nid, d, c));
        }
        entries.sort_by_key(|e| e.0);
        const PER: usize = (MAX_BLOCK - 8) / 24;
        let mut leaves = vec![];
        for chunk in entries.chunks(PER) {
            let mut d = vec![0x02, 0];
            d.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
            d.extend_from_slice(&0u32.to_le_bytes());
            for (nid, bd, bs) in chunk {
                d.extend_from_slice(&(*nid as u64).to_le_bytes());
                d.extend_from_slice(&bd.to_le_bytes());
                d.extend_from_slice(&bs.to_le_bytes());
            }
            leaves.push((chunk[0].0, self.block(&d, true)?));
        }
        if leaves.len() == 1 {
            return Ok(leaves[0].1);
        }
        let mut d = vec![0x02, 1];
        d.extend_from_slice(&(leaves.len() as u16).to_le_bytes());
        d.extend_from_slice(&0u32.to_le_bytes());
        for (nid, bid) in &leaves {
            d.extend_from_slice(&(*nid as u64).to_le_bytes());
            d.extend_from_slice(&bid.to_le_bytes());
        }
        self.block(&d, true)
    }
    fn page(&mut self, mut body: Vec<u8>, ptype: u8) -> io::Result<(u64, u64)> {
        let ib = self.alloc(PAGE, PAGE);
        let bid = self.next_page_bid;
        self.next_page_bid += 4;
        body.resize(496, 0);
        let c = crc(&body);
        body.extend_from_slice(&[ptype, ptype]);
        body.extend_from_slice(&sig(ib, bid).to_le_bytes());
        body.extend_from_slice(&c.to_le_bytes());
        body.extend_from_slice(&bid.to_le_bytes());
        self.put(ib, &body)?;
        Ok((bid, ib))
    }
    /// B-tree pages; returns the root (bid, ib).
    fn btree(&mut self, entries: Vec<(u64, Vec<u8>)>, ptype: u8, cb_leaf: usize, max_leaf: usize) -> io::Result<(u64, u64)> {
        let mk = |ents: &[Vec<u8>], cb: usize, max: usize, level: u8| -> Vec<u8> {
            let mut b: Vec<u8> = ents.concat();
            b.resize(488, 0);
            b.extend_from_slice(&[ents.len() as u8, max as u8, cb as u8, level, 0, 0, 0, 0]);
            b
        };
        let mut level: Vec<(u64, u64, u64)> = vec![];
        if entries.is_empty() {
            let (bid, ib) = self.page(mk(&[], cb_leaf, max_leaf, 0), ptype)?;
            return Ok((bid, ib));
        }
        for chunk in entries.chunks(max_leaf) {
            let ents: Vec<Vec<u8>> = chunk.iter().map(|e| e.1.clone()).collect();
            let (bid, ib) = self.page(mk(&ents, cb_leaf, max_leaf, 0), ptype)?;
            level.push((chunk[0].0, bid, ib));
        }
        let mut lv = 0u8;
        while level.len() > 1 {
            lv += 1;
            let mut next = vec![];
            for chunk in level.chunks(20) {
                let ents: Vec<Vec<u8>> = chunk.iter().map(|(k, b, i)| [k.to_le_bytes(), b.to_le_bytes(), i.to_le_bytes()].concat()).collect();
                let (bid, ib) = self.page(mk(&ents, 24, 20, lv), ptype)?;
                next.push((chunk[0].0, bid, ib));
            }
            level = next;
        }
        Ok((level[0].1, level[0].2))
    }
}

// ── messaging model ───────────────────────────────────────────────────────

#[derive(Clone)]
pub struct PstAttachment {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
    pub content_id: Option<String>,
}

#[derive(Clone, Default)]
pub struct PstMessage {
    pub subject: String,
    pub from: (String, String),
    pub to: Vec<(String, String)>,
    pub cc: Vec<(String, String)>,
    pub bcc: Vec<(String, String)>,
    pub date: i64,
    pub message_id: String,
    pub text: Option<String>,
    pub html: Option<String>,
    pub headers: String,
    pub read: bool,
    pub flagged: bool,
    pub attachments: Vec<PstAttachment>,
    /// Item class; empty = IPM.Note (mail). IPM.Contact / IPM.Appointment / IPM.Task for other items.
    pub class: String,
    /// Extra standard properties (override the defaults with the same id).
    pub extra: Vec<(u16, PV)>,
    /// Named properties: (property set GUID, LID, value), mapped through the name-to-ID map.
    pub named: Vec<([u8; 16], u32, PV)>,
}

pub struct PstFolder {
    pub name: String,
    pub messages: Vec<PstMessage>,
    pub children: Vec<PstFolder>,
}

/// A message from .eml bytes.
pub fn message_from_eml(raw: &[u8], read: bool, flagged: bool) -> Option<PstMessage> {
    use mail_parser::MessageParser;
    let msg = MessageParser::default().parse(raw)?;
    let root = msg.root();
    let list = |l: Option<mail_parser::AddressList>| -> Vec<(String, String)> {
        l.map(|l| l.mailboxes().map(|m| (m.name().unwrap_or_default().to_string(), m.address().unwrap_or_default().to_string())).collect()).unwrap_or_default()
    };
    let from = list(root.from()).into_iter().next().unwrap_or_default();
    let headers_end = raw.windows(4).position(|w| w == b"\r\n\r\n").or_else(|| raw.windows(2).position(|w| w == b"\n\n")).unwrap_or(0);
    let mut attachments = vec![];
    for p in msg.attachments() {
        let mime = p.content_type().map(|ct| format!("{}/{}", ct.ctype(), ct.subtype().unwrap_or("octet-stream"))).unwrap_or_else(|| "application/octet-stream".into());
        attachments.push(PstAttachment {
            name: p.attachment_name().unwrap_or("attachment").to_string(),
            mime,
            data: p.decoded().into_owned(),
            content_id: p.content_id().map(|c| c.trim_matches(['<', '>']).to_string()),
        });
    }
    Some(PstMessage {
        subject: root.subject().unwrap_or_default().to_string(),
        from,
        to: list(root.to()),
        cc: list(root.cc()),
        bcc: list(root.bcc()),
        date: root.date().map(|d| d.to_timestamp()).unwrap_or(0),
        message_id: root.message_id().map(|m| format!("<{m}>")).unwrap_or_default(),
        text: msg.body_text(0).map(|t| t.into_owned()),
        html: msg.body_html(0).map(|t| t.into_owned()),
        headers: String::from_utf8_lossy(&raw[..headers_end]).to_string(),
        read,
        flagged,
        attachments,
        ..Default::default()
    })
}

/// Outlook's own empty .pst (Outlook 2016, Unicode), used as the structural template.
const TEMPLATE: &[u8] = include_bytes!("../tests/data/Empty.pst");

fn pv_from(tag: u32, v: &crate::pff::Val) -> Option<PV> {
    use crate::pff::Val;
    Some(match (tag & 0xFFFF, v) {
        (0x0002 | 0x0003, Val::Int(i)) => PV::I32(*i as i32),
        (0x0014, Val::Int(i)) => PV::I64(*i),
        (0x000B, Val::Bool(b)) => PV::Bool(*b),
        (0x0040, Val::Time(x)) => PV::Time(*x),
        (0x001F | 0x001E, Val::Str(x)) => PV::Str(x.clone()),
        (0x0102, Val::Bin(b)) => PV::Bin(b.clone()),
        _ => return None,
    })
}

#[allow(dead_code)]
fn entry_id(uid: &[u8; 16], nid: u32) -> Vec<u8> {
    let mut e = vec![0u8; 4];
    e.extend_from_slice(uid);
    e.extend_from_slice(&nid.to_le_bytes());
    e
}

struct Node {
    nid: u32,
    parent: u32,
    blocks: Vec<Vec<u8>>,
    subs: Vec<Sub>,
}

const CONTENTS_COLS: &[u32] = &[0x0017_0003, 0x001A_001F, 0x0036_0003, 0x0037_001F, 0x0039_0040, 0x0042_001F, 0x0057_000B, 0x0058_000B, 0x0070_001F, 0x0071_0102, 0x0E03_001F, 0x0E04_001F, 0x0E06_0040, 0x0E07_0003, 0x0E08_0003, 0x0E17_0003, 0x0E30_0102, 0x0E33_0014, 0x0E34_0102, 0x0E38_0003, 0x0E3C_0102, 0x0E3D_0102, 0x1097_0003, 0x3008_0040, 0x3013_0102, 0x65C6_0003, 0x1090_0003];
const HIERARCHY_COLS: &[u32] = &[0x0E30_0102, 0x0E33_0014, 0x0E34_0102, 0x0E38_0003, 0x3001_001F, 0x3602_0003, 0x3603_0003, 0x360A_000B, 0x3613_001F, 0x6635_0003, 0x6636_0003];
const ASSOC_COLS: &[u32] = &[0x001A_001F, 0x0E07_0003, 0x0E17_0003, 0x3001_001F, 0x6800_001F, 0x6803_000B, 0x6805_1003, 0x682F_001F, 0x7003_0003, 0x7004_0102, 0x7005_0102, 0x7006_001F, 0x7007_0003];
const RECIPIENT_COLS: &[u32] = &[0x0C15_0003, 0x0E0F_000B, 0x0FF9_0102, 0x0FFE_0003, 0x0FFF_0102, 0x3001_001F, 0x3002_001F, 0x3003_001F, 0x300B_0102, 0x3900_0003, 0x39FF_001F, 0x3A40_000B, 0x39FE_001F, 0x5FF6_001F];
const ATTACH_COLS: &[u32] = &[0x0E20_0003, 0x3704_001F, 0x3705_0003, 0x370B_0003];

fn node_table(nid: u32, parent: u32, cols: &[u32], rows: &[(u32, Vec<(u32, PV)>)]) -> Node {
    let mut subs = Subs::default();
    let blocks = tc(cols, rows, &mut subs);
    Node { nid, parent, blocks, subs: subs.list }
}

fn node_pc(nid: u32, parent: u32, props: &[(u16, PV)]) -> Node {
    let mut subs = Subs::default();
    let blocks = pc(props, &mut subs);
    Node { nid, parent, blocks, subs: subs.list }
}

fn folder_props(name: &str, count: usize, unread: usize, has_children: bool, class: &str) -> Vec<(u16, PV)> {
    vec![
        (0x3001, PV::Str(name.into())),
        (0x3602, PV::I32(count as i32)),
        (0x3603, PV::I32(unread as i32)),
        (0x360A, PV::Bool(has_children)),
        (0x3613, PV::Str(class.into())),
    ]
}

fn hierarchy_row(nid: u32, name: &str, count: usize, unread: usize, has_children: bool, class: &str) -> (u32, Vec<(u32, PV)>) {
    (
        nid,
        vec![
            (0x3001_001F, PV::Str(name.into())),
            (0x3602_0003, PV::I32(count as i32)),
            (0x3603_0003, PV::I32(unread as i32)),
            (0x360A_000B, PV::Bool(has_children)),
            (0x3613_001F, PV::Str(class.into())),
        ],
    )
}

fn message_node(nid: u32, parent: u32, m: &PstMessage, now: i64) -> (Node, Vec<(u32, PV)>) {
    let mut subs = Subs::default();
    let to = m.to.iter().map(|a| if a.0.is_empty() { a.1.clone() } else { a.0.clone() }).collect::<Vec<_>>().join("; ");
    let cc = m.cc.iter().map(|a| if a.0.is_empty() { a.1.clone() } else { a.0.clone() }).collect::<Vec<_>>().join("; ");
    let size = (m.text.as_ref().map(|t| t.len()).unwrap_or(0) + m.html.as_ref().map(|t| t.len()).unwrap_or(0) + m.attachments.iter().map(|a| a.data.len()).sum::<usize>() + 512) as i32;
    let flags = (if m.read { 0x01 } else { 0 }) | (if m.attachments.is_empty() { 0 } else { 0x10 });
    let date = if m.date > 0 { m.date } else { now };
    let from_name = if m.from.0.is_empty() { m.from.1.clone() } else { m.from.0.clone() };
    let class = if m.class.is_empty() { "IPM.Note".to_string() } else { m.class.clone() };
    let mut props: Vec<(u16, PV)> = vec![
        (0x001A, PV::Str(class.clone())),
        (0x0017, PV::I32(1)),
        (0x0036, PV::I32(0)),
        (0x0037, PV::Str(m.subject.clone())),
        (0x0E1D, PV::Str(m.subject.clone())),
        (0x0070, PV::Str(m.subject.clone())),
        (0x0039, PV::Time(date)),
        (0x0E06, PV::Time(date)),
        (0x3007, PV::Time(date)),
        (0x3008, PV::Time(date)),
        (0x0E07, PV::I32(flags)),
        (0x0E08, PV::I32(size)),
        (0x0E17, PV::I32(0)),
        (0x0C1A, PV::Str(from_name.clone())),
        (0x0C1E, PV::Str("SMTP".into())),
        (0x0C1F, PV::Str(m.from.1.clone())),
        (0x5D01, PV::Str(m.from.1.clone())),
        (0x0042, PV::Str(from_name)),
        (0x0064, PV::Str("SMTP".into())),
        (0x0065, PV::Str(m.from.1.clone())),
        (0x0E04, PV::Str(to.clone())),
        (0x0E03, PV::Str(cc.clone())),
        (0x3FDE, PV::I32(65001)),
        (0x0E1F, PV::Bool(false)),
    ];
    if !m.message_id.is_empty() {
        props.push((0x1035, PV::Str(m.message_id.clone())));
    }
    if !m.headers.is_empty() {
        props.push((0x007D, PV::Str(m.headers.clone())));
    }
    if let Some(t) = &m.text {
        props.push((0x1000, PV::Str(t.clone())));
    }
    if let Some(h) = &m.html {
        props.push((0x1013, PV::Bin(h.as_bytes().to_vec())));
        props.push((0x1016, PV::I32(3)));
    } else {
        props.push((0x1016, PV::I32(1)));
    }
    if m.flagged {
        props.push((0x1090, PV::I32(2)));
    }
    for (id, v) in &m.extra {
        props.retain(|(i, _)| i != id);
        props.push((*id, v.clone()));
    }
    props.sort_by_key(|p| p.0);
    let blocks = pc(&props, &mut subs);

    // Recipients
    let mut rrows = vec![];
    for (kind, list) in [(1, &m.to), (2, &m.cc), (3, &m.bcc)] {
        for (name, email) in list {
            let n = if name.is_empty() { email.clone() } else { name.clone() };
            rrows.push((
                rrows.len() as u32,
                vec![
                    (0x0C15_0003, PV::I32(kind)),
                    (0x0E0F_000B, PV::Bool(true)),
                    (0x0FFE_0003, PV::I32(6)),
                    (0x3001_001F, PV::Str(n.clone())),
                    (0x3002_001F, PV::Str("SMTP".into())),
                    (0x3003_001F, PV::Str(email.clone())),
                    (0x3900_0003, PV::I32(0)),
                    (0x39FE_001F, PV::Str(email.clone())),
                    (0x5FF6_001F, PV::Str(n)),
                ],
            ));
        }
    }
    let mut rsubs = Subs::default();
    let rblocks = tc(RECIPIENT_COLS, &rrows, &mut rsubs);
    subs.list.push(Sub { nid: 0x692, blocks: rblocks, children: rsubs.list });

    // Attachments: table + one property context per attachment.
    if !m.attachments.is_empty() {
        let mut arows = vec![];
        for (i, a) in m.attachments.iter().enumerate() {
            let anid = (((i as u32) + 1) << 5) | 0x05;
            let mut asubs = Subs::default();
            let mut ap = vec![
                (0x3701, PV::Bin(a.data.clone())),
                (0x3704, PV::Str(a.name.clone())),
                (0x3707, PV::Str(a.name.clone())),
                (0x3001, PV::Str(a.name.clone())),
                (0x370E, PV::Str(a.mime.clone())),
                (0x3705, PV::I32(1)),
                (0x370B, PV::I32(-1)),
                (0x0E20, PV::I32(a.data.len() as i32)),
                (0x7FFE, PV::Bool(false)),
            ];
            if let Some(cid) = &a.content_id {
                ap.push((0x3712, PV::Str(cid.clone())));
            }
            let ablocks = pc(&ap, &mut asubs);
            subs.list.push(Sub { nid: anid, blocks: ablocks, children: asubs.list });
            arows.push((
                anid,
                vec![
                    (0x0E20_0003, PV::I32(a.data.len() as i32)),
                    (0x3704_001F, PV::Str(a.name.clone())),
                    (0x3705_0003, PV::I32(1)),
                    (0x370B_0003, PV::I32(-1)),
                ],
            ));
        }
        let mut tsubs = Subs::default();
        let tblocks = tc(ATTACH_COLS, &arows, &mut tsubs);
        subs.list.push(Sub { nid: 0x671, blocks: tblocks, children: tsubs.list });
    }
    let row = vec![
        (0x0017_0003, PV::I32(1)),
        (0x001A_001F, PV::Str(class)),
        (0x0036_0003, PV::I32(0)),
        (0x0037_001F, PV::Str(m.subject.clone())),
        (0x0039_0040, PV::Time(date)),
        (0x0042_001F, PV::Str(if m.from.0.is_empty() { m.from.1.clone() } else { m.from.0.clone() })),
        (0x0070_001F, PV::Str(m.subject.clone())),
        (0x0E03_001F, PV::Str(cc)),
        (0x0E04_001F, PV::Str(to)),
        (0x0E06_0040, PV::Time(date)),
        (0x0E07_0003, PV::I32(flags)),
        (0x0E08_0003, PV::I32(size)),
        (0x0E17_0003, PV::I32(0)),
        (0x1090_0003, PV::I32(if m.flagged { 2 } else { 0 })),
        (0x3008_0040, PV::Time(date)),
    ];
    (Node { nid, parent, blocks, subs: subs.list }, row)
}

type Row = (u32, Vec<(u32, PV)>);

struct FolderAcc {
    nid: u32,
    parent: u32,
    name: String,
    /// IPF.Note | IPF.Appointment | IPF.Contact | IPF.Task
    class: String,
    contents: Vec<Row>,
    unread: usize,
}

/// Incremental .pst writer: messages go to disk as they're added, so exporting a large mailbox
/// only keeps the small table rows in memory.
pub struct PstWriter {
    names: NameMap,
    ndb: Ndb,
    nbt: BTreeMap<u32, (u64, u64, u32)>,
    folders: Vec<FolderAcc>,
    ipm_cols: Vec<u32>,
    ipm_template_rows: Vec<Row>,
    next_folder: u32,
    next_msg: u32,
    written: usize,
    now: i64,
}

const IPM: u32 = 0x8022;
const NID_NAME_TO_ID: u32 = 0x61;

/// The PST name-to-ID map (MS-PST 2.4.7): named properties (GUID + LID or name) → property ids
/// 0x8000+. Starts from Outlook's own map in the template and appends what exports need.
struct NameMap {
    parent: u32,
    buckets: u32,
    guids: Vec<u8>,
    entries: Vec<u8>,
    strings: Vec<u8>,
}

impl NameMap {
    fn from_template(t: &mut crate::pff::Pff) -> io::Result<NameMap> {
        let (d, s, parent) = *t.nodes.get(&NID_NAME_TO_ID).ok_or_else(|| io::Error::other("template has no name-to-id map"))?;
        let p = t.props(d, s)?;
        let bin = |id: u16| match p.get(&id) {
            Some(crate::pff::Val::Bin(b)) => b.clone(),
            _ => vec![],
        };
        let buckets = match p.get(&0x0001) {
            Some(crate::pff::Val::Int(n)) if *n > 0 => *n as u32,
            _ => 251,
        };
        Ok(NameMap { parent, buckets, guids: bin(0x0002), entries: bin(0x0003), strings: bin(0x0004) })
    }

    /// GUID index as stored in NAMEID records: 1 PS_MAPI, 2 PS_PUBLIC_STRINGS, 3+ the GUID stream.
    fn guid_index(&mut self, g: [u8; 16]) -> u16 {
        if let Some(i) = self.guids.chunks(16).position(|c| c == g) {
            return i as u16 + 3;
        }
        self.guids.extend_from_slice(&g);
        (self.guids.len() / 16 - 1) as u16 + 3
    }

    /// Property id for a numeric named property, adding it to the map if needed.
    fn numeric(&mut self, g: [u8; 16], lid: u32) -> u16 {
        let gi = self.guid_index(g);
        let kind = gi << 1; // N bit 0 = numeric
        for (i, e) in self.entries.chunks(8).enumerate() {
            let id = u32::from_le_bytes(e[0..4].try_into().unwrap());
            let k = u16::from_le_bytes(e[4..6].try_into().unwrap());
            if id == lid && k == kind {
                let idx = u16::from_le_bytes(e[6..8].try_into().unwrap());
                return 0x8000 + idx;
            } else if i == usize::MAX {
                unreachable!()
            }
        }
        let idx = (self.entries.len() / 8) as u16;
        self.entries.extend_from_slice(&lid.to_le_bytes());
        self.entries.extend_from_slice(&kind.to_le_bytes());
        self.entries.extend_from_slice(&idx.to_le_bytes());
        0x8000 + idx
    }

    /// The map's property context: counts, streams and the hash buckets (0x1000 + bucket).
    fn props(&self) -> Vec<(u16, PV)> {
        let mut buckets: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
        for e in self.entries.chunks(8) {
            let id = u32::from_le_bytes(e[0..4].try_into().unwrap());
            let k = u16::from_le_bytes(e[4..6].try_into().unwrap()) as u32;
            let (hash, record) = if k & 1 == 0 {
                (id ^ k, e.to_vec())
            } else {
                // String names: the bucket record holds the CRC of the UTF-16 name.
                let off = id as usize;
                let len = self.strings.get(off..off + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize).unwrap_or(0);
                let crc = crc(self.strings.get(off + 4..off + 4 + len).unwrap_or_default());
                (crc ^ k, [crc.to_le_bytes().as_slice(), &e[4..8]].concat())
            };
            buckets.entry(0x1000 + (hash % self.buckets) as u16).or_default().extend_from_slice(&record);
        }
        let mut out = vec![
            (0x0001, PV::I32(self.buckets as i32)),
            (0x0002, PV::Bin(self.guids.clone())),
            (0x0003, PV::Bin(self.entries.clone())),
            (0x0004, PV::Bin(self.strings.clone())),
        ];
        out.extend(buckets.into_iter().map(|(k, v)| (k, PV::Bin(v))));
        out
    }
}

fn tbl(folder: u32, t: u32) -> u32 {
    (folder & !0x1F) | t
}

impl PstWriter {
    /// Start a new .pst named `display_name` (shown as the top folder in Outlook).
    pub fn create(path: &Path, display_name: &str) -> io::Result<PstWriter> {
        let mut uid = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut uid);
        let mut tpl = crate::pff::Pff::from_bytes(TEMPLATE)?;
        let names = NameMap::from_template(&mut tpl)?;
        let mut w = PstWriter {
            names,
            ndb: Ndb::new(path)?,
            nbt: BTreeMap::new(),
            folders: vec![],
            ipm_cols: vec![],
            ipm_template_rows: vec![],
            next_folder: 0x410,
            next_msg: 0x10000,
            written: 0,
            now: chrono::Utc::now().timestamp(),
        };
        // Outlook's own empty data file is the template: every special node (name-to-id map, table
        // templates, search queues and folders, Deleted Items, common views) is copied as Outlook
        // wrote it. Only the store properties and the folder list under the IPM subtree are new.
        let mut t = crate::pff::Pff::from_bytes(TEMPLATE)?;
        let mut tnids: Vec<u32> = t.nodes.keys().copied().collect();
        tnids.sort();
        for nid in tnids {
            let (d, sb, parent) = t.nodes[&nid];
            // Store, IPM hierarchy and the name-to-ID map are written fresh.
            if nid == 0x21 || nid == tbl(IPM, 0x0D) || nid == NID_NAME_TO_ID {
                continue;
            }
            if sb != 0 {
                return Err(io::Error::other("template node with subnodes"));
            }
            let blocks = t.data_blocks(d)?;
            w.put_node(Node { nid, parent, blocks, subs: vec![] })?;
        }
        // Store: same properties as the template, new identity and name.
        let (sd, ss, _) = t.nodes[&0x21];
        let mut store: Vec<(u16, PV)> = vec![];
        let mut tprops: Vec<(u16, crate::pff::Val)> = t.props(sd, ss)?.into_iter().collect();
        tprops.sort_by_key(|x| x.0);
        for (id, v) in tprops {
            use crate::pff::Val;
            let pv = match (id, v) {
                (0x0FF9, _) => PV::Bin(uid.to_vec()),
                (0x3001, _) => PV::Str(display_name.into()),
                (0x35E0..=0x35E7, Val::Bin(mut b)) if b.len() == 24 => {
                    b[4..20].copy_from_slice(&uid);
                    PV::Bin(b)
                }
                (_, Val::Int(i)) => PV::I32(i as i32),
                (_, Val::Bool(x)) => PV::Bool(x),
                (_, Val::Str(x)) => PV::Str(x),
                (_, Val::Bin(b)) => PV::Bin(b),
                (_, Val::Time(x)) => PV::Time(x),
                _ => continue,
            };
            store.push((id, pv));
        }
        w.put_node(node_pc(0x21, 0, &store))?;
        // IPM subtree hierarchy: the template's rows (Deleted Items) + the exported folders (at the end).
        let (hd, hs, _) = t.nodes[&tbl(IPM, 0x0D)];
        w.ipm_cols = t.table_columns(hd)?;
        for (rid, vals) in t.table(hd, hs)? {
            let mut row = vec![];
            for &tag in &w.ipm_cols {
                if let Some(pv) = vals.get(&((tag >> 16) as u16)).and_then(|v| pv_from(tag, v)) {
                    row.push((tag, pv));
                }
            }
            w.ipm_template_rows.push((rid, row));
        }
        Ok(w)
    }

    fn put_node(&mut self, n: Node) -> io::Result<()> {
        let d = self.ndb.data(&n.blocks)?;
        let s = self.ndb.subs(&n.subs)?;
        self.nbt.insert(n.nid, (d, s, n.parent));
        Ok(())
    }

    /// A folder under `parent` (None = top level). Returns its id for `add_message` / sub-folders.
    pub fn folder(&mut self, parent: Option<u32>, name: &str) -> u32 {
        self.folder_of(parent, name, "IPF.Note")
    }

    /// A folder for other item types: "IPF.Appointment", "IPF.Contact", "IPF.Task".
    pub fn folder_of(&mut self, parent: Option<u32>, name: &str, class: &str) -> u32 {
        let nid = (self.next_folder << 5) | 0x02;
        self.next_folder += 1;
        self.folders.push(FolderAcc { nid, parent: parent.unwrap_or(IPM), name: name.into(), class: class.into(), contents: vec![], unread: 0 });
        nid
    }

    pub fn add_message(&mut self, folder: u32, m: &PstMessage) -> io::Result<()> {
        let mnid = (self.next_msg << 5) | 0x04;
        self.next_msg += 1;
        let resolved;
        let m = if m.named.is_empty() {
            m
        } else {
            let mut c = m.clone();
            for (g, lid, v) in std::mem::take(&mut c.named) {
                let id = self.names.numeric(g, lid);
                c.extra.push((id, v));
            }
            resolved = c;
            &resolved
        };
        let (node, row) = message_node(mnid, folder, m, self.now);
        self.put_node(node)?;
        let f = self.folders.iter_mut().find(|f| f.nid == folder).ok_or_else(|| io::Error::other("unknown folder"))?;
        f.contents.push((mnid, row));
        if !m.read {
            f.unread += 1;
        }
        self.written += 1;
        Ok(())
    }

    /// Write the folders, the indexes and the header. Returns the number of messages.
    pub fn finish(mut self) -> io::Result<usize> {
        let folders = std::mem::take(&mut self.folders);
        let child_rows = |parent: u32| -> Vec<Row> {
            folders
                .iter()
                .filter(|f| f.parent == parent)
                .map(|f| hierarchy_row(f.nid, &f.name, f.contents.len(), f.unread, folders.iter().any(|c| c.parent == f.nid), &f.class))
                .collect()
        };
        for f in &folders {
            let children = child_rows(f.nid);
            self.put_node(node_pc(f.nid, f.parent, &folder_props(&f.name, f.contents.len(), f.unread, !children.is_empty(), &f.class)))?;
            self.put_node(node_table(tbl(f.nid, 0x0D), 0, HIERARCHY_COLS, &children))?;
            self.put_node(node_table(tbl(f.nid, 0x0E), 0, CONTENTS_COLS, &f.contents))?;
            self.put_node(node_table(tbl(f.nid, 0x0F), 0, ASSOC_COLS, &[]))?;
        }
        let mut ipm_rows = std::mem::take(&mut self.ipm_template_rows);
        ipm_rows.extend(child_rows(IPM));
        let cols = self.ipm_cols.clone();
        self.put_node(node_table(tbl(IPM, 0x0D), 0, &cols, &ipm_rows))?;
        let names = self.names.props();
        let parent = self.names.parent;
        self.put_node(node_pc(NID_NAME_TO_ID, parent, &names))?;
        let written = self.written;
        let PstWriter { mut ndb, nbt, .. } = self;
        finish_ndb(&mut ndb, &nbt)?;
        Ok(written)
    }
}

/// Write `folders` (with sub-folders and messages) as a new Unicode .pst named `display_name`.
pub fn write(path: &Path, display_name: &str, folders: &[PstFolder]) -> io::Result<usize> {
    fn walk(w: &mut PstWriter, parent: Option<u32>, f: &PstFolder) -> io::Result<()> {
        let id = w.folder(parent, &f.name);
        for m in &f.messages {
            w.add_message(id, m)?;
        }
        for c in &f.children {
            walk(w, Some(id), c)?;
        }
        Ok(())
    }
    let mut w = PstWriter::create(path, display_name)?;
    for f in folders {
        walk(&mut w, None, f)?;
    }
    w.finish()
}

fn finish_ndb(ndb: &mut Ndb, nbt: &BTreeMap<u32, (u64, u64, u32)>) -> io::Result<()> {
    let mut bbt = std::mem::take(&mut ndb.bbt);
    bbt.sort_by_key(|b| b.0);
    let bbt_entries: Vec<(u64, Vec<u8>)> = bbt
        .iter()
        .map(|(bid, ib, cb)| (*bid, [bid.to_le_bytes().as_slice(), &ib.to_le_bytes(), &cb.to_le_bytes(), &2u16.to_le_bytes(), &0u32.to_le_bytes()].concat()))
        .collect();
    let nbt_entries: Vec<(u64, Vec<u8>)> = nbt
        .iter()
        .map(|(nid, (d, s, p))| (*nid as u64, [(*nid as u64).to_le_bytes().as_slice(), &d.to_le_bytes(), &s.to_le_bytes(), &p.to_le_bytes(), &0u32.to_le_bytes()].concat()))
        .collect();
    let (bbt_bid, bbt_ib) = ndb.btree(bbt_entries, 0x80, 24, 20)?;
    let (nbt_bid, nbt_ib) = ndb.btree(nbt_entries, 0x81, 32, 15)?;

    // Allocation maps (+ deprecated PMap / FMap / FPMap pages, all valid).
    let eof = ndb.cursor.div_ceil(PAGE) * PAGE;
    let namaps = (eof - AMAP_FIRST).div_ceil(AMAP_DATA).max(1);
    ndb.ensure_amap(namaps - 1);
    let mut free_total = 0u64;
    let mut fm = [0u8; 128];
    let map_page = |ib: u64, bits: &[u8; 496], ptype: u8| -> Vec<u8> {
        let mut p = bits.to_vec();
        let c = crc(&p);
        p.extend_from_slice(&[ptype, ptype, 0, 0]);
        p.extend_from_slice(&c.to_le_bytes());
        p.extend_from_slice(&ib.to_le_bytes());
        p
    };
    let longest_free = |bits: &[u8; 496]| -> u8 {
        let (mut best, mut run) = (0u32, 0u32);
        for i in 0..496 * 8 {
            if bits[i / 8] & (0x80 >> (i % 8)) == 0 {
                run += 1;
                best = best.max(run);
            } else {
                run = 0;
            }
        }
        best.min(255) as u8
    };
    let mut last_amap = AMAP_FIRST;
    for i in 0..namaps {
        let base = AMAP_FIRST + i * AMAP_DATA;
        let bits = ndb.amaps[i as usize];
        let used: u64 = bits.iter().map(|b| b.count_ones() as u64).sum::<u64>() * 64;
        // Space past EOF in the last range counts as free.
        free_total += AMAP_DATA - used;
        if (i as usize) < 128 {
            fm[i as usize] = longest_free(&bits);
        }
        ndb.put(base, &map_page(base, &bits, 0x84))?;
        last_amap = base;
        let mut extra = 1;
        if i % 8 == 0 {
            ndb.put(base + PAGE, &map_page(base + PAGE, &[0xFF; 496], 0x83))?;
            extra += 1;
            if i >= 128 && (i - 128) % 496 == 0 {
                let mut fmap = [0u8; 496];
                for (k, e) in fmap.iter_mut().enumerate() {
                    if let Some(b) = ndb.amaps.get((i + k as u64) as usize) {
                        *e = longest_free(b);
                    }
                }
                ndb.put(base + extra * PAGE, &map_page(base + extra * PAGE, &fmap, 0x82))?;
                extra += 1;
            }
            if i >= 8192 && (i - 8192) % (496 * 64) == 0 {
                ndb.put(base + extra * PAGE, &map_page(base + extra * PAGE, &[0xFF; 496], 0x85))?;
            }
        }
    }
    let eof = eof.max(AMAP_FIRST + (namaps - 1) * AMAP_DATA + reserved_pages(namaps - 1) * PAGE);

    // ── header ──
    let mut h = vec![0u8; 564];
    h[0..4].copy_from_slice(b"!BDN");
    h[8..10].copy_from_slice(b"SM");
    h[10..12].copy_from_slice(&23u16.to_le_bytes());
    h[12..14].copy_from_slice(&19u16.to_le_bytes());
    h[14] = 1;
    h[15] = 1;
    h[32..40].copy_from_slice(&ndb.next_page_bid.to_le_bytes());
    h[40..44].copy_from_slice(&rand::random::<u32>().to_le_bytes());
    // rgnid: next free NID per type.
    for t in 0..32u32 {
        let o = 44 + 4 * t as usize;
        let from_template = u32::from_le_bytes(TEMPLATE[o..o + 4].try_into().unwrap()) >> 5;
        let used = nbt.keys().filter(|n| *n & 0x1F == t).map(|n| (n >> 5) + 1).max().unwrap_or(0);
        let idx = from_template.max(used).max(0x400);
        h[o..o + 4].copy_from_slice(&((idx << 5) | t).to_le_bytes());
    }
    h[184..192].copy_from_slice(&eof.to_le_bytes());
    h[192..200].copy_from_slice(&last_amap.to_le_bytes());
    h[200..208].copy_from_slice(&free_total.to_le_bytes());
    h[216..224].copy_from_slice(&nbt_bid.to_le_bytes());
    h[224..232].copy_from_slice(&nbt_ib.to_le_bytes());
    h[232..240].copy_from_slice(&bbt_bid.to_le_bytes());
    h[240..248].copy_from_slice(&bbt_ib.to_le_bytes());
    h[248] = 0x02; // fAMapValid = VALID_AMAP2
    h[256..384].copy_from_slice(&fm);
    h[384..512].copy_from_slice(&[0xFF; 128]);
    h[512] = 0x80;
    h[513] = 0; // NDB_CRYPT_NONE
    h[516..524].copy_from_slice(&ndb.next_bid.to_le_bytes());
    let partial = crc(&h[8..8 + 471]);
    h[4..8].copy_from_slice(&partial.to_le_bytes());
    let full = crc(&h[8..8 + 516]);
    h[524..528].copy_from_slice(&full.to_le_bytes());
    ndb.put(0, &h)?;
    // Zero-fill up to the end of file (sparse gaps would read as garbage on some systems).
    ndb.f.flush()?;
    let file = ndb.f.get_mut();
    file.set_len(eof)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<PstFolder> {
        let msg = |s: &str, att: bool| PstMessage {
            subject: s.into(),
            from: ("Ana Pop".into(), "ana@firma.ro".into()),
            to: vec![("Bogdan Ionescu".into(), "bogdan@firma.ro".into())],
            cc: vec![("".into(), "contabil@firma.ro".into())],
            bcc: vec![],
            date: 1_763_100_000,
            message_id: format!("<{s}@firma.ro>").replace(' ', "-"),
            text: Some(format!("Bună ziua,\r\n\r\n{s} — text cu diacritice: ăîșțâ.\r\n")),
            html: Some(format!("<p>Bună ziua, <b>{s}</b></p>")),
            headers: String::new(),
            read: s.contains("citit"),
            flagged: s.contains("important"),
            attachments: if att { vec![PstAttachment { name: "Factură.pdf".into(), mime: "application/pdf".into(), data: (0..20_000u32).map(|i| (i % 251) as u8).collect(), content_id: None }] } else { vec![] },
            ..Default::default()
        };
        vec![
            PstFolder { name: "Inbox".into(), messages: (0..40).map(|i| msg(&format!("mesaj {i} {}", if i % 3 == 0 { "citit" } else { "nou" }), i % 5 == 0)).collect(), children: vec![PstFolder { name: "Clienți".into(), messages: vec![msg("oferta important", true)], children: vec![] }] },
            PstFolder { name: "Sent Items".into(), messages: vec![msg("răspuns citit", false)], children: vec![] },
        ]
    }

    /// CLEAR_PST_OUT=<path> cargo test --lib write_sample -- --ignored  (for opening in Outlook)
    #[test]
    #[ignore]
    fn write_sample() {
        let p = std::env::var("CLEAR_PST_OUT").expect("set CLEAR_PST_OUT");
        write(Path::new(&p), "Clear Mail test export", &sample()).unwrap();
    }

    /// Folders of growing size, to bisect what Outlook accepts: CLEAR_PST_OUT=<f> cargo test --lib sizes_sample -- --ignored
    #[test]
    #[ignore]
    fn sizes_sample() {
        let out = std::env::var("CLEAR_PST_OUT").unwrap();
        let one = sample()[0].messages[0].clone();
        let folders: Vec<PstFolder> = [20usize, 40, 61, 62, 63, 80, 120, 200]
            .iter()
            .map(|&n| PstFolder {
                name: format!("n{n}"),
                messages: (0..n).map(|i| PstMessage { subject: format!("Message {i}"), attachments: vec![], ..one.clone() }).collect(),
                children: vec![],
            })
            .collect();
        let _ = std::fs::remove_file(&out);
        write(std::path::Path::new(&out), "Sizes", &folders).unwrap();
    }

    /// Large folders (multi-block heaps, row matrix over several blocks) — the layout Outlook
    /// accepts: rows read back, and every block of multi-block node data but the last is full.
    #[test]
    fn large_folders_read_back() {
        use outlook_pst::messaging::store::{Store, UnicodeStore};
        for n in [61usize, 200, 1000] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("p.pst");
            let mut f = sample();
            let one = f[1].messages.remove(0);
            f[1].messages = (0..n).map(|i| PstMessage { subject: format!("s{i}"), from: one.from.clone(), to: one.to.clone(), cc: vec![], bcc: vec![], date: one.date, message_id: String::new(), text: Some("x".into()), html: None, headers: String::new(), read: true, flagged: false, attachments: vec![], ..Default::default() }).collect();
            write(&path, "probe", &f[1..]).unwrap();
            let store = UnicodeStore::read(std::rc::Rc::new(outlook_pst::UnicodePstFile::open(&path).unwrap())).unwrap();
            let root = store.open_folder(&store.properties().ipm_sub_tree_entry_id().unwrap()).unwrap();
            let row = root.hierarchy_table().unwrap().rows_matrix().find(|r| u32::from(r.id()) & 0x1F == 2 && u32::from(r.id()) >= 0x8200).map(|r| u32::from(r.id()));
            let eid = store.properties().make_entry_id(outlook_pst::ndb::node_id::NodeId::from(row.unwrap())).unwrap();
            let folder = store.open_folder(&eid).unwrap();
            assert_eq!(folder.contents_table().map(|c| c.rows_matrix().count()), Some(n));
            let mut p = crate::pff::Pff::open(&path).unwrap();
            let nodes: Vec<(u64, u64)> = p.nodes.values().map(|(d, s, _)| (*d, *s)).collect();
            for (d, s) in nodes {
                let mut bids = vec![d];
                bids.extend(p.subnodes(s).unwrap().values().map(|x| x.0));
                for bid in bids.into_iter().filter(|b| *b != 0) {
                    let blocks = p.data_blocks(bid).unwrap();
                    assert!(blocks[..blocks.len() - 1].iter().all(|b| b.len() == MAX_BLOCK), "short block in {bid:#x}");
                }
            }
        }
    }

    #[test]
    fn written_pst_reads_back_with_both_readers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.pst");
        assert_eq!(write(&path, "Clear Mail export", &sample()).unwrap(), 42);

        // Our reader
        let mut p = crate::pff::Pff::open(&path).unwrap();
        let folders = p.folders().unwrap();
        let names: Vec<&str> = folders.iter().map(|f| f.1.as_str()).collect();
        assert!(names.contains(&"Inbox") && names.contains(&"Inbox/Clienți") && names.contains(&"Sent Items"), "{names:?}");
        let mut got = vec![];
        p.each_message(&mut |m| {
            got.push((m.folder.clone(), crate::pff::to_eml(&m)));
            true
        })
        .unwrap();
        assert_eq!(got.len(), 42);
        let (folder, eml) = got.iter().find(|(f, _)| f == "Inbox/Clienți").unwrap();
        assert_eq!(folder, "Inbox/Clienți");
        let b = crate::parse::body(eml).unwrap();
        assert!(b.html.unwrap().contains("oferta important"));
        assert_eq!(b.attachments[0].name, "Factură.pdf");
        assert_eq!(crate::parse::attachment(eml, b.attachments[0].index).unwrap().1.len(), 20_000);
        let parsed = crate::parse::parse(eml).unwrap();
        assert_eq!(parsed.subject, "oferta important");
        assert_eq!(parsed.from.email, "ana@firma.ro");

        // Microsoft's outlook-pst crate (independent implementation, checks CRCs and structure)
        let mut n = 0;
        crate::pstconv::convert(&path, &mut |_| {
            n += 1;
            true
        })
        .unwrap();
        assert_eq!(n, 42, "outlook-pst should read every message");
    }
}
