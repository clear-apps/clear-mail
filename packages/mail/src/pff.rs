//! Outlook data files (.pst / .ost), read-only, written from the public [MS-PST] spec and the
//! libpff notes: Unicode PST (512-byte pages) and Outlook 2013+ OST/PST (4 KiB pages, deflate-
//! compressed blocks, which the outlook-pst crate doesn't read). Layers: NDB (B-trees, blocks,
//! data trees, subnodes) → LTP (heap-on-node, BTH, property and table contexts) → folders and
//! messages, converted to RFC 5322 for import.
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

fn bad(m: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, m.into())
}
type R<T> = std::io::Result<T>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Unicode,
    /// Outlook 2013+ (wVer 36): 4 KiB pages, compressed blocks.
    Unicode4k,
}

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

pub struct Pff {
    f: Box<dyn ReadSeek>,
    pub format: Format,
    crypt: u8,
    blocks: HashMap<u64, (u64, u16)>,
    /// nid → (bid data, bid subnodes, parent nid)
    pub nodes: HashMap<u32, (u64, u64, u32)>,
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// [MS-PST] 5.1 mpbbCrypt (R | S | I), as in the outlook-pst crate (MIT).
static KEY_DATA: [u8; 768] = [
    65, 54, 19, 98, 168, 33, 110, 187, 244, 22, 204, 4, 127, 100, 232, 93, 30, 242, 203, 42, 116,
    197, 94, 53, 210, 149, 71, 158, 150, 45, 154, 136, 76, 125, 132, 63, 219, 172, 49, 182, 72, 95,
    246, 196, 216, 57, 139, 231, 35, 59, 56, 142, 200, 193, 223, 37, 177, 32, 165, 70, 96, 78, 156,
    251, 170, 211, 86, 81, 69, 124, 85, 0, 7, 201, 43, 157, 133, 155, 9, 160, 143, 173, 179, 15,
    99, 171, 137, 75, 215, 167, 21, 90, 113, 102, 66, 191, 38, 74, 107, 152, 250, 234, 119, 83,
    178, 112, 5, 44, 253, 89, 58, 134, 126, 206, 6, 235, 130, 120, 87, 199, 141, 67, 175, 180, 28,
    212, 91, 205, 226, 233, 39, 79, 195, 8, 114, 128, 207, 176, 239, 245, 40, 109, 190, 48, 77, 52,
    146, 213, 14, 60, 34, 50, 229, 228, 249, 159, 194, 209, 10, 129, 18, 225, 238, 145, 131, 118,
    227, 151, 230, 97, 138, 23, 121, 164, 183, 220, 144, 122, 92, 140, 2, 166, 202, 105, 222, 80,
    26, 17, 147, 185, 82, 135, 88, 252, 237, 29, 55, 73, 27, 106, 224, 41, 51, 153, 189, 108, 217,
    148, 243, 64, 84, 111, 240, 198, 115, 184, 214, 62, 101, 24, 68, 31, 221, 103, 16, 241, 12, 25,
    236, 174, 3, 161, 20, 123, 169, 11, 255, 248, 163, 192, 162, 1, 247, 46, 188, 36, 104, 117, 13,
    254, 186, 47, 181, 208, 218, 61, 20, 83, 15, 86, 179, 200, 122, 156, 235, 101, 72, 23, 22, 21,
    159, 2, 204, 84, 124, 131, 0, 13, 12, 11, 162, 98, 168, 118, 219, 217, 237, 199, 197, 164, 220,
    172, 133, 116, 214, 208, 167, 155, 174, 154, 150, 113, 102, 195, 99, 153, 184, 221, 115, 146,
    142, 132, 125, 165, 94, 209, 93, 147, 177, 87, 81, 80, 128, 137, 82, 148, 79, 78, 10, 107, 188,
    141, 127, 110, 71, 70, 65, 64, 68, 1, 17, 203, 3, 63, 247, 244, 225, 169, 143, 60, 58, 249,
    251, 240, 25, 48, 130, 9, 46, 201, 157, 160, 134, 73, 238, 111, 77, 109, 196, 45, 129, 52, 37,
    135, 27, 136, 170, 252, 6, 161, 18, 56, 253, 76, 66, 114, 100, 19, 55, 36, 106, 117, 119, 67,
    255, 230, 180, 75, 54, 92, 228, 216, 53, 61, 69, 185, 44, 236, 183, 49, 43, 41, 7, 104, 163,
    14, 105, 123, 24, 158, 33, 57, 190, 40, 26, 91, 120, 245, 35, 202, 42, 176, 175, 62, 254, 4,
    140, 231, 229, 152, 50, 149, 211, 246, 74, 232, 166, 234, 233, 243, 213, 47, 112, 32, 242, 31,
    5, 103, 173, 85, 16, 206, 205, 227, 39, 59, 218, 186, 215, 194, 38, 212, 145, 29, 210, 28, 34,
    51, 248, 250, 241, 90, 239, 207, 144, 182, 139, 181, 189, 192, 191, 8, 151, 30, 108, 226, 97,
    224, 198, 193, 89, 171, 187, 88, 222, 95, 223, 96, 121, 126, 178, 138, 71, 241, 180, 230, 11,
    106, 114, 72, 133, 78, 158, 235, 226, 248, 148, 83, 224, 187, 160, 2, 232, 90, 9, 171, 219,
    227, 186, 198, 124, 195, 16, 221, 57, 5, 150, 48, 245, 55, 96, 130, 140, 201, 19, 74, 107, 29,
    243, 251, 143, 38, 151, 202, 145, 23, 1, 196, 50, 45, 110, 49, 149, 255, 217, 35, 209, 0, 94,
    121, 220, 68, 59, 26, 40, 197, 97, 87, 32, 144, 61, 131, 185, 67, 190, 103, 210, 70, 66, 118,
    192, 109, 91, 126, 178, 15, 22, 41, 60, 169, 3, 84, 13, 218, 93, 223, 246, 183, 199, 98, 205,
    141, 6, 211, 105, 92, 134, 214, 20, 247, 165, 102, 117, 172, 177, 233, 69, 33, 112, 12, 135,
    159, 116, 164, 34, 76, 111, 191, 31, 86, 170, 46, 179, 120, 51, 80, 176, 163, 146, 188, 207,
    25, 28, 167, 99, 203, 30, 77, 62, 75, 27, 155, 79, 231, 240, 238, 173, 58, 181, 89, 4, 234, 64,
    85, 37, 81, 229, 122, 137, 56, 104, 82, 123, 252, 39, 174, 215, 189, 250, 7, 244, 204, 142, 95,
    239, 53, 156, 132, 43, 21, 213, 119, 52, 73, 182, 18, 10, 127, 113, 136, 253, 157, 24, 65, 125,
    147, 216, 88, 44, 206, 254, 36, 175, 222, 184, 54, 200, 161, 128, 166, 153, 152, 168, 47, 14,
    129, 101, 115, 228, 194, 162, 138, 212, 225, 17, 208, 8, 139, 42, 242, 237, 154, 100, 63, 193,
    108, 249, 236,
];

impl Pff {
    pub fn open(path: &Path) -> R<Pff> {
        Pff::from_reader(Box::new(BufReader::new(File::open(path)?)))
    }

    /// From bytes in memory (the PST template built into the app).
    pub fn from_bytes(data: &'static [u8]) -> R<Pff> {
        Pff::from_reader(Box::new(std::io::Cursor::new(data)))
    }

    fn from_reader(mut f: Box<dyn ReadSeek>) -> R<Pff> {
        let mut h = vec![0u8; 564];
        f.read_exact(&mut h)?;
        if &h[0..4] != b"!BDN" {
            return Err(bad("not an Outlook data file"));
        }
        let format = match u16le(&h, 10) {
            23 => Format::Unicode,
            36 => Format::Unicode4k,
            v => return Err(bad(format!("Outlook data file version {v} (ANSI) is read by the other importer"))),
        };
        let crypt = h[513];
        let nbt_ib = u64le(&h, 224);
        let bbt_ib = u64le(&h, 240);
        let mut p = Pff { f, format, crypt, blocks: HashMap::new(), nodes: HashMap::new() };
        let mut leaves = vec![];
        p.walk(bbt_ib, &mut leaves, 0)?;
        for e in &leaves {
            p.blocks.insert(u64le(e, 0) & !1, (u64le(e, 8), u16le(e, 16)));
        }
        leaves.clear();
        p.walk(nbt_ib, &mut leaves, 0)?;
        for e in &leaves {
            p.nodes.insert(u64le(e, 0) as u32, (u64le(e, 8), u64le(e, 16), u32le(e, 24)));
        }
        Ok(p)
    }

    fn read_at(&mut self, off: u64, n: usize) -> R<Vec<u8>> {
        let mut v = vec![0u8; n];
        self.f.seek(SeekFrom::Start(off))?;
        self.f.read_exact(&mut v)?;
        Ok(v)
    }

    fn page_size(&self) -> usize {
        if self.format == Format::Unicode4k { 4096 } else { 512 }
    }

    /// Collect all leaf entries of a B-tree.
    fn walk(&mut self, ib: u64, out: &mut Vec<Vec<u8>>, depth: usize) -> R<()> {
        if depth > 16 {
            return Err(bad("B-tree too deep"));
        }
        let ps = self.page_size();
        let p = self.read_at(ib, ps)?;
        let (cent, cbent, level) = match self.format {
            Format::Unicode => (p[488] as usize, p[490] as usize, p[491]),
            Format::Unicode4k => (u16le(&p, 4056) as usize, p[4060] as usize, p[4061]),
        };
        if cbent == 0 || cent * cbent > ps - 16 {
            return Err(bad("damaged B-tree page"));
        }
        for i in 0..cent {
            let e = &p[i * cbent..(i + 1) * cbent];
            if level == 0 {
                out.push(e.to_vec());
            } else {
                let child = u64le(e, 16);
                self.walk(child, out, depth + 1)?;
            }
        }
        Ok(())
    }

    /// One block's data (decrypted / decompressed).
    pub fn block(&mut self, bid: u64) -> R<Vec<u8>> {
        let (ib, cb) = *self.blocks.get(&(bid & !1)).ok_or_else(|| bad(format!("missing block {bid:#x}")))?;
        let internal = bid & 2 != 0;
        match self.format {
            Format::Unicode => {
                let mut data = self.read_at(ib, cb as usize)?;
                if !internal {
                    self.decrypt(&mut data, bid as u32);
                }
                Ok(data)
            }
            Format::Unicode4k => {
                let total = (cb as usize + 24).div_ceil(512) * 512;
                let raw = self.read_at(ib, total)?;
                let t = &raw[total - 24..];
                let inflated = u16le(t, 18) as usize;
                let mut data = raw[..cb as usize].to_vec();
                if inflated != 0 && inflated != cb as usize {
                    let mut out = Vec::with_capacity(inflated);
                    let ok = flate2::read::ZlibDecoder::new(&data[..]).read_to_end(&mut out).is_ok();
                    if !ok {
                        out.clear();
                        flate2::read::DeflateDecoder::new(&data[..]).read_to_end(&mut out).map_err(|e| bad(format!("block {bid:#x}: {e}")))?;
                    }
                    data = out;
                }
                if !internal {
                    self.decrypt(&mut data, bid as u32);
                }
                Ok(data)
            }
        }
    }

    fn decrypt(&self, data: &mut [u8], key: u32) {
        match self.crypt {
            1 => data.iter_mut().for_each(|b| *b = KEY_DATA[512 + *b as usize]),
            2 => cyclic(data, key),
            _ => {}
        }
    }

    /// A node's data blocks (follows XBLOCK / XXBLOCK).
    pub fn data_blocks(&mut self, bid: u64) -> R<Vec<Vec<u8>>> {
        if bid == 0 {
            return Ok(vec![]);
        }
        if bid & 2 == 0 {
            return Ok(vec![self.block(bid)?]);
        }
        let b = self.block(bid)?;
        if b.len() < 8 || b[0] != 0x01 {
            return Err(bad("unexpected internal block"));
        }
        let (level, n) = (b[1], u16le(&b, 2) as usize);
        let mut out = vec![];
        for i in 0..n {
            let child = u64le(&b, 8 + i * 8);
            if level == 1 {
                out.push(self.block(child)?);
            } else {
                out.extend(self.data_blocks(child)?);
            }
        }
        Ok(out)
    }

    /// Subnodes of a node: nid → (bid data, bid subnodes).
    pub fn subnodes(&mut self, bid: u64) -> R<HashMap<u32, (u64, u64)>> {
        let mut out = HashMap::new();
        if bid == 0 {
            return Ok(out);
        }
        let b = self.block(bid)?;
        if b.len() < 8 || b[0] != 0x02 {
            return Err(bad("unexpected subnode block"));
        }
        let (level, n) = (b[1], u16le(&b, 2) as usize);
        for i in 0..n {
            if level == 0 {
                let o = 8 + i * 24;
                out.insert(u64le(&b, o) as u32, (u64le(&b, o + 8), u64le(&b, o + 16)));
            } else {
                let o = 8 + i * 16;
                out.extend(self.subnodes(u64le(&b, o + 8))?);
            }
        }
        Ok(out)
    }
}

/// NDB_CRYPT_CYCLIC ([MS-PST] 5.2).
fn cyclic(data: &mut [u8], key: u32) {
    let (r, sb, i) = (&KEY_DATA[..256], &KEY_DATA[256..512], &KEY_DATA[512..]);
    let mut w = (key ^ (key >> 16)) as u16;
    for b in data.iter_mut() {
        let (lo, hi) = (w as u8, (w >> 8) as u8);
        let mut v = b.wrapping_add(lo);
        v = r[v as usize];
        v = v.wrapping_add(hi);
        v = sb[v as usize];
        v = v.wrapping_sub(hi);
        v = i[v as usize];
        *b = v.wrapping_sub(lo);
        w = w.wrapping_add(1);
    }
}

// ── LTP: heap-on-node, BTH, property / table contexts ─────────────────────

/// A property value.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Int(i64),
    Bool(bool),
    Time(i64),
    Str(String),
    Bin(Vec<u8>),
    Other,
}

impl Val {
    pub fn str(&self) -> Option<String> {
        match self {
            Val::Str(s) => Some(s.clone()),
            _ => None,
        }
    }
}

struct Heap {
    blocks: Vec<Vec<u8>>,
}

impl Heap {
    fn new(blocks: Vec<Vec<u8>>) -> R<Heap> {
        if blocks.is_empty() || blocks[0].len() < 12 || blocks[0][2] != 0xEC {
            return Err(bad("not a heap-on-node"));
        }
        Ok(Heap { blocks })
    }
    fn client_sig(&self) -> u8 {
        self.blocks[0][3]
    }
    fn user_root(&self) -> u32 {
        u32le(&self.blocks[0], 4)
    }
    fn item(&self, hid: u32) -> R<&[u8]> {
        if hid == 0 {
            return Ok(&[]);
        }
        let index = ((hid >> 5) & 0x7FF) as usize;
        let block = (hid >> 16) as usize;
        let b = self.blocks.get(block).ok_or_else(|| bad("heap block out of range"))?;
        let map = u16le(b, 0) as usize;
        let count = u16le(b, map) as usize;
        if index == 0 || index > count {
            return Err(bad("heap index out of range"));
        }
        let start = u16le(b, map + 4 + (index - 1) * 2) as usize;
        let end = u16le(b, map + 4 + index * 2) as usize;
        b.get(start..end).ok_or_else(|| bad("heap item out of range"))
    }
    /// BTH records: (key, data).
    fn bth(&self, hid: u32) -> R<Vec<(Vec<u8>, Vec<u8>)>> {
        let h = self.item(hid)?;
        if h.len() < 8 || h[0] != 0xB5 {
            return Err(bad("not a BTH"));
        }
        let (ck, ce, levels, root) = (h[1] as usize, h[2] as usize, h[3], u32le(h, 4));
        let mut out = vec![];
        self.bth_level(root, ck, ce, levels, &mut out)?;
        Ok(out)
    }
    fn bth_level(&self, hid: u32, ck: usize, ce: usize, level: u8, out: &mut Vec<(Vec<u8>, Vec<u8>)>) -> R<()> {
        if hid == 0 {
            return Ok(());
        }
        let d = self.item(hid)?;
        if level == 0 {
            for r in d.chunks_exact(ck + ce) {
                out.push((r[..ck].to_vec(), r[ck..].to_vec()));
            }
        } else {
            for r in d.chunks_exact(ck + 4) {
                self.bth_level(u32le(r, ck), ck, ce, level - 1, out)?;
            }
        }
        Ok(())
    }
}

fn utf16(b: &[u8]) -> String {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&w).trim_end_matches('\0').to_string()
}

fn filetime(v: i64) -> i64 {
    v / 10_000_000 - 11_644_473_600
}

impl Pff {
    /// Raw bytes of an HNID: heap item, or a subnode's data.
    fn hnid(&mut self, heap: &Heap, subs: &HashMap<u32, (u64, u64)>, hnid: u32) -> R<Vec<u8>> {
        if hnid & 0x1F == 0 {
            Ok(heap.item(hnid)?.to_vec())
        } else {
            let (bid, _) = *subs.get(&hnid).ok_or_else(|| bad("missing subnode"))?;
            Ok(self.data_blocks(bid)?.concat())
        }
    }

    fn decode(&mut self, heap: &Heap, subs: &HashMap<u32, (u64, u64)>, ty: u16, inline: &[u8]) -> R<Val> {
        Ok(match ty {
            0x0002 => Val::Int(i16::from_le_bytes([inline[0], inline[1]]) as i64),
            0x0003 => Val::Int(i32::from_le_bytes(inline[..4].try_into().unwrap()) as i64),
            0x000B => Val::Bool(inline[0] != 0),
            0x0014 | 0x0040 => {
                let raw = if inline.len() >= 8 { inline[..8].to_vec() } else { self.hnid(heap, subs, u32le(inline, 0))? };
                let v = i64::from_le_bytes(raw.get(..8).ok_or_else(|| bad("short value"))?.try_into().unwrap());
                if ty == 0x0040 { Val::Time(filetime(v)) } else { Val::Int(v) }
            }
            0x001F => Val::Str(utf16(&self.hnid(heap, subs, u32le(inline, 0))?)),
            0x001E => Val::Str(String::from_utf8_lossy(&self.hnid(heap, subs, u32le(inline, 0))?).trim_end_matches('\0').to_string()),
            0x0102 => Val::Bin(self.hnid(heap, subs, u32le(inline, 0))?),
            _ => Val::Other,
        })
    }

    /// Property context of a node (or subnode): prop id → value.
    pub fn props(&mut self, bid_data: u64, bid_sub: u64) -> R<HashMap<u16, Val>> {
        let heap = Heap::new(self.data_blocks(bid_data)?)?;
        if heap.client_sig() != 0xBC {
            return Err(bad("not a property context"));
        }
        let subs = self.subnodes(bid_sub)?;
        let mut out = HashMap::new();
        for (k, d) in heap.bth(heap.user_root())? {
            let id = u16le(&k, 0);
            let ty = u16le(&d, 0);
            if let Ok(v) = self.decode(&heap, &subs, ty, &d[2..6]) {
                out.insert(id, v);
            }
        }
        Ok(out)
    }

    /// Column tags of a table context.
    pub fn table_columns(&mut self, bid_data: u64) -> R<Vec<u32>> {
        let heap = Heap::new(self.data_blocks(bid_data)?)?;
        let info = heap.item(heap.user_root())?;
        Ok((0..info[1] as usize).map(|i| u32le(info, 22 + i * 8)).collect())
    }

    /// Table context rows: (row id, prop id → value).
    pub fn table(&mut self, bid_data: u64, bid_sub: u64) -> R<Vec<(u32, HashMap<u16, Val>)>> {
        let heap = Heap::new(self.data_blocks(bid_data)?)?;
        if heap.client_sig() != 0x7C {
            return Err(bad("not a table context"));
        }
        let subs = self.subnodes(bid_sub)?;
        let info = heap.item(heap.user_root())?.to_vec();
        let ncols = info[1] as usize;
        let row_size = u16le(&info, 8) as usize; // TCI_bm
        let ib_1b = u16le(&info, 6) as usize;
        let rows_hnid = u32le(&info, 14);
        let cols: Vec<(u32, usize, usize, usize)> =
            (0..ncols).map(|i| { let o = 22 + i * 8; (u32le(&info, o), u16le(&info, o + 4) as usize, info[o + 6] as usize, info[o + 7] as usize) }).collect();
        if row_size == 0 || rows_hnid == 0 {
            return Ok(vec![]);
        }
        let blocks: Vec<Vec<u8>> = if rows_hnid & 0x1F == 0 {
            vec![heap.item(rows_hnid)?.to_vec()]
        } else {
            let (bid, _) = *subs.get(&rows_hnid).ok_or_else(|| bad("missing row matrix"))?;
            self.data_blocks(bid)?
        };
        let mut out = vec![];
        for b in &blocks {
            for row in b.chunks_exact(row_size) {
                let ceb = &row[ib_1b..];
                let mut vals = HashMap::new();
                let mut rid = 0u32;
                for &(tag, ib, cb, ibit) in &cols {
                    let present = ceb.get(ibit / 8).map(|x| x & (0x80 >> (ibit % 8)) != 0).unwrap_or(false);
                    let id = (tag >> 16) as u16;
                    if id == 0x67F2 {
                        rid = u32le(row, ib);
                    }
                    if !present {
                        continue;
                    }
                    let ty = (tag & 0xFFFF) as u16;
                    let inline = &row[ib..ib + cb];
                    if let Ok(v) = self.decode(&heap, &subs, ty, &[inline, &[0u8; 8]].concat()) {
                        vals.insert(id, v);
                    }
                }
                out.push((rid, vals));
            }
        }
        Ok(out)
    }
}

// ── messaging: folders and messages ───────────────────────────────────────

pub struct Message {
    pub folder: String,
    pub props: HashMap<u16, Val>,
    pub recipients: Vec<HashMap<u16, Val>>,
    pub attachments: Vec<(HashMap<u16, Val>, Option<Vec<u8>>)>,
}

const NID_ROOT_FOLDER: u32 = 0x122;

impl Pff {
    fn node_props(&mut self, nid: u32) -> R<HashMap<u16, Val>> {
        let (d, s, _) = *self.nodes.get(&nid).ok_or_else(|| bad("missing node"))?;
        self.props(d, s)
    }

    /// Folder paths below the IPM subtree ("Inbox", "Inbox/Clients"…), by folder nid.
    pub fn folders(&mut self) -> R<Vec<(u32, String)>> {
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for (&nid, &(_, _, parent)) in &self.nodes {
            if nid & 0x1F == 0x02 && nid != parent {
                children.entry(parent).or_default().push(nid);
            }
        }
        // The IPM subtree is the root folder's child that holds the mail folders.
        let store = self.node_props(0x21).ok();
        let ipm = store
            .as_ref()
            .and_then(|p| match p.get(&0x35E0) {
                Some(Val::Bin(b)) if b.len() >= 24 => Some(u32le(b, 20)),
                _ => None,
            })
            .unwrap_or(NID_ROOT_FOLDER);
        let mut out = vec![];
        let mut stack = vec![(ipm, String::new())];
        while let Some((nid, path)) = stack.pop() {
            for &c in children.get(&nid).map(|v| v.as_slice()).unwrap_or(&[]) {
                let name = self.node_props(c).ok().and_then(|p| p.get(&0x3001).and_then(Val::str)).unwrap_or_else(|| "Folder".into());
                let p = if path.is_empty() { name } else { format!("{path}/{name}") };
                out.push((c, p.clone()));
                stack.push((c, p));
            }
        }
        Ok(out)
    }

    pub fn message(&mut self, nid: u32, folder: &str) -> R<Message> {
        let (d, s, _) = *self.nodes.get(&nid).ok_or_else(|| bad("missing message"))?;
        let props = self.props(d, s)?;
        let subs = self.subnodes(s)?;
        let recipients = match subs.get(&0x692) {
            Some(&(rd, rs)) => self.table(rd, rs).map(|t| t.into_iter().map(|r| r.1).collect()).unwrap_or_default(),
            None => vec![],
        };
        let mut attachments = vec![];
        if let Some(&(ad, as_)) = subs.get(&0x671) {
            for (rid, _) in self.table(ad, as_).unwrap_or_default() {
                if let Some(&(pd, ps)) = subs.get(&rid) {
                    if let Ok(p) = self.props(pd, ps) {
                        let data = match p.get(&0x3701) {
                            Some(Val::Bin(b)) => Some(b.clone()),
                            _ => None,
                        };
                        attachments.push((p, data));
                    }
                }
            }
        }
        Ok(Message { folder: folder.into(), props, recipients, attachments })
    }

    /// Every mail message with its folder path (IPM.Note*, reports); stops when `sink` says so.
    pub fn each_message(&mut self, sink: &mut dyn FnMut(Message) -> bool) -> R<usize> {
        let folders = self.folders()?;
        let mut by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
        for (&nid, &(_, _, parent)) in &self.nodes {
            if nid & 0x1F == 0x04 {
                by_parent.entry(parent).or_default().push(nid);
            }
        }
        let mut n = 0;
        for (fnid, path) in folders {
            let mut msgs = by_parent.remove(&fnid).unwrap_or_default();
            msgs.sort_unstable();
            for m in msgs {
                let Ok(msg) = self.message(m, &path) else { continue };
                let class = msg.props.get(&0x001A).and_then(Val::str).unwrap_or_else(|| "IPM.Note".into()).to_ascii_uppercase();
                if !class.starts_with("IPM.NOTE") && !class.starts_with("REPORT") && !class.starts_with("IPM.SCHEDULE") {
                    continue;
                }
                n += 1;
                if !sink(msg) {
                    return Ok(n);
                }
            }
        }
        Ok(n)
    }
}

// ── compressed RTF bodies (LZFu, [MS-OXRTFCP]) and HTML de-encapsulation ([MS-OXRTFEX]) ──

/// PR_RTF_COMPRESSED → RTF bytes (Microsoft's compressed-rtf crate, [MS-OXRTFCP]).
pub fn lzfu(data: &[u8]) -> Option<Vec<u8>> {
    compressed_rtf::decompress_rtf(data).ok().map(String::into_bytes)
}

/// Windows-1252 byte → char (RTF \'hh escapes).
fn cp1252(b: u8) -> char {
    const HI: [u16; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C,
        0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
    ];
    if (0x80..0xA0).contains(&b) {
        char::from_u32(HI[(b - 0x80) as usize] as u32).unwrap_or('?')
    } else {
        b as char
    }
}

/// RTF → (HTML if it was encapsulated HTML, else plain text).
pub fn rtf_body(rtf: &[u8]) -> (Option<String>, Option<String>) {
    let from_html = rtf.windows(9).any(|w| w == b"\\fromhtml");
    let mut out = String::new();
    // Per group: (skip destination, inside \*\htmltag)
    let mut stack: Vec<(bool, bool)> = vec![(false, false)];
    let mut suppress = false; // \htmlrtf … \htmlrtf0
    let mut uc_skip = 0usize;
    let mut i = 0;
    let n = rtf.len();
    let emit = |out: &mut String, c: char, st: &[(bool, bool)], suppress: bool| {
        let (skip, tag) = *st.last().unwrap();
        if !skip && (tag || !suppress) {
            out.push(c);
        }
    };
    while i < n {
        let c = rtf[i];
        match c {
            b'{' => {
                let top = *stack.last().unwrap();
                stack.push(top);
                i += 1;
            }
            b'}' => {
                if stack.len() > 1 {
                    stack.pop();
                }
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= n {
                    break;
                }
                let d = rtf[i];
                if d == b'\'' && i + 2 < n {
                    if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&rtf[i + 1..i + 3]).unwrap_or(""), 16) {
                        if uc_skip > 0 {
                            uc_skip -= 1;
                        } else {
                            emit(&mut out, cp1252(v), &stack, suppress);
                        }
                    }
                    i += 3;
                } else if d.is_ascii_alphabetic() {
                    let s = i;
                    while i < n && rtf[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let word = std::str::from_utf8(&rtf[s..i]).unwrap_or("");
                    let ns = i;
                    if i < n && (rtf[i] == b'-' || rtf[i].is_ascii_digit()) {
                        i += 1;
                        while i < n && rtf[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                    let num: Option<i32> = std::str::from_utf8(&rtf[ns..i]).ok().and_then(|x| x.parse().ok());
                    if i < n && rtf[i] == b' ' {
                        i += 1;
                    }
                    let top = stack.last_mut().unwrap();
                    match word {
                        "htmlrtf" => suppress = num != Some(0),
                        "htmltag" => top.1 = true,
                        "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "object" | "header" | "footer" | "generator" | "listtable" | "listoverridetable" | "rsidtbl" | "themedata" | "datastore" | "latentstyles" => top.0 = true,
                        "par" | "line" => emit(&mut out, '\n', &stack, suppress),
                        "tab" => emit(&mut out, '\t', &stack, suppress),
                        "u" => {
                            if let Some(v) = num {
                                let cp = if v < 0 { (v + 65536) as u32 } else { v as u32 };
                                if let Some(ch) = char::from_u32(cp) {
                                    emit(&mut out, ch, &stack, suppress);
                                }
                                uc_skip = 1;
                            }
                        }
                        _ => {}
                    }
                } else if d == b'*' {
                    // {\*\dest …}: ignorable unless it's an HTML tag.
                    let rest = &rtf[i + 1..(i + 10).min(n)];
                    if !rest.starts_with(b"\\htmltag") {
                        stack.last_mut().unwrap().0 = true;
                    }
                    i += 1;
                } else {
                    // \{ \} \\ and other control symbols
                    if matches!(d, b'{' | b'}' | b'\\') {
                        emit(&mut out, d as char, &stack, suppress);
                    } else if d == b'~' {
                        emit(&mut out, '\u{a0}', &stack, suppress);
                    }
                    i += 1;
                }
            }
            b'\r' | b'\n' => i += 1,
            _ => {
                if uc_skip > 0 {
                    uc_skip -= 1;
                } else {
                    emit(&mut out, cp1252(c), &stack, suppress);
                }
                i += 1;
            }
        }
    }
    if from_html {
        (Some(out), None)
    } else {
        (None, Some(out.trim().to_string()))
    }
}

// ── RFC 5322 ──────────────────────────────────────────────────────────────

fn b64(data: &[u8]) -> String {
    use base64::Engine as _;
    let s = base64::engine::general_purpose::STANDARD.encode(data);
    s.as_bytes().chunks(76).map(|c| std::str::from_utf8(c).unwrap_or_default()).collect::<Vec<_>>().join("\r\n") + "\r\n"
}

fn hdr(v: &str) -> String {
    let v = v.replace(['\r', '\n'], " ");
    if v.is_ascii() {
        v
    } else {
        use base64::Engine as _;
        format!("=?UTF-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(v.as_bytes()))
    }
}

/// Rebuild the message as .eml: original Internet headers when the file kept them.
pub fn to_eml(m: &Message) -> Vec<u8> {
    let p = |id: u16| m.props.get(&id);
    let s = |id: u16| p(id).and_then(Val::str);
    let mut out = String::new();
    let mut have = std::collections::HashSet::new();
    if let Some(h) = s(0x007D) {
        let mut skip = false;
        for line in h.split("\r\n").flat_map(|l| l.split('\n')) {
            if line.is_empty() {
                continue;
            }
            if line.starts_with(' ') || line.starts_with('\t') {
                if !skip {
                    out.push_str(line);
                    out.push_str("\r\n");
                }
                continue;
            }
            let name = line.split(':').next().unwrap_or("").to_ascii_lowercase();
            skip = matches!(name.as_str(), "content-type" | "content-transfer-encoding" | "mime-version" | "content-disposition");
            if !skip {
                have.insert(name);
                out.push_str(line);
                out.push_str("\r\n");
            }
        }
    }
    if !have.contains("from") {
        let name = s(0x0C1A).unwrap_or_default();
        let email = s(0x5D01).or_else(|| s(0x0C1F).filter(|e| e.contains('@'))).unwrap_or_else(|| "unknown@localhost".into());
        out.push_str(&format!("From: {} <{}>\r\n", hdr(&name), email));
    }
    let rcpt = |kind: i64| -> Vec<String> {
        m.recipients
            .iter()
            .filter(|r| matches!(r.get(&0x0C15), Some(Val::Int(k)) if *k == kind))
            .map(|r| {
                let name = r.get(&0x3001).and_then(Val::str).unwrap_or_default();
                let email = r.get(&0x39FE).and_then(Val::str).or_else(|| r.get(&0x3003).and_then(Val::str).filter(|e| e.contains('@'))).unwrap_or_default();
                if email.is_empty() { hdr(&name) } else { format!("{} <{email}>", hdr(&name)) }
            })
            .collect()
    };
    for (name, kind, fallback) in [("to", 1, 0x0E04u16), ("cc", 2, 0x0E03)] {
        if !have.contains(name) {
            let list = rcpt(kind);
            let v = if list.is_empty() { s(fallback).map(|x| hdr(&x)).unwrap_or_default() } else { list.join(", ") };
            if !v.is_empty() {
                out.push_str(&format!("{}: {v}\r\n", if name == "to" { "To" } else { "Cc" }));
            }
        }
    }
    if !have.contains("subject") {
        out.push_str(&format!("Subject: {}\r\n", hdr(&s(0x0037).unwrap_or_default())));
    }
    if !have.contains("date") {
        let t = match (p(0x0039), p(0x0E06)) {
            (Some(Val::Time(t)), _) | (_, Some(Val::Time(t))) => *t,
            _ => 0,
        };
        if let Some(d) = chrono::DateTime::from_timestamp(t, 0) {
            out.push_str(&format!("Date: {}\r\n", d.to_rfc2822()));
        }
    }
    if !have.contains("message-id") {
        if let Some(id) = s(0x1035) {
            out.push_str(&format!("Message-ID: {id}\r\n"));
        }
    }
    let text = s(0x1000);
    let html = match p(0x1013) {
        Some(Val::Bin(b)) => Some(String::from_utf8(b.clone()).unwrap_or_else(|_| b.iter().map(|&c| c as char).collect())),
        Some(Val::Str(x)) => Some(x.clone()),
        _ => None,
    };
    // Only a compressed RTF body (older Outlook / some meeting requests): decompress and convert.
    let (html, text) = match (&html, &text, p(0x1009)) {
        (None, None, Some(Val::Bin(c))) => match lzfu(c) {
            Some(rtf) => rtf_body(&rtf),
            None => (None, None),
        },
        _ => (html, text),
    };
    out.push_str("MIME-Version: 1.0\r\n");
    let boundary = format!("clear-{}", uuid::Uuid::new_v4().simple());
    let alt = format!("{boundary}-alt");
    let part = |ct: &str, body: &str| format!("Content-Type: {ct}; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}", b64(body.as_bytes()));
    let body = match (&text, &html) {
        (Some(t), Some(h)) => format!("Content-Type: multipart/alternative; boundary=\"{alt}\"\r\n\r\n--{alt}\r\n{}--{alt}\r\n{}--{alt}--\r\n", part("text/plain", t), part("text/html", h)),
        (None, Some(h)) => part("text/html", h),
        (Some(t), None) => part("text/plain", t),
        (None, None) => part("text/plain", ""),
    };
    let atts: Vec<_> = m.attachments.iter().filter_map(|(p, d)| d.as_ref().map(|d| (p, d))).collect();
    if atts.is_empty() {
        out.push_str(&body);
    } else {
        out.push_str(&format!("Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n{body}"));
        for (ap, data) in atts {
            let name = ap.get(&0x3707).and_then(Val::str).or_else(|| ap.get(&0x3704).and_then(Val::str)).unwrap_or_else(|| "attachment".into());
            let mime = ap.get(&0x370E).and_then(Val::str).unwrap_or_else(|| crate::smtp::mime_for(&name).to_string());
            let safe = hdr(&name).replace('"', "'");
            let cid = ap.get(&0x3712).and_then(Val::str).map(|c| format!("Content-ID: <{}>\r\n", c.trim_matches(['<', '>']))).unwrap_or_default();
            out.push_str(&format!(
                "--{boundary}\r\nContent-Type: {mime}; name=\"{safe}\"\r\nContent-Disposition: attachment; filename=\"{safe}\"\r\n{cid}Content-Transfer-Encoding: base64\r\n\r\n{}",
                b64(data)
            ));
        }
        out.push_str(&format!("--{boundary}--\r\n"));
    }
    out.into_bytes()
}

/// Folder path + .eml for every message (the importer's interface).
pub fn convert(path: &Path, sink: &mut dyn FnMut(String, Vec<u8>) -> bool) -> R<usize> {
    let mut pff = Pff::open(path)?;
    pff.each_message(&mut |m| sink(m.folder.clone(), to_eml(&m)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CLEAR_OST=<a real .ost/.pst> cargo test --lib pff -- --ignored --nocapture
    #[test]
    #[ignore]
    fn reads_a_real_outlook_file() {
        let path = std::env::var("CLEAR_OST").expect("set CLEAR_OST");
        let mut p = Pff::open(Path::new(&path)).unwrap();
        eprintln!("format {:?}: {} nodes", p.format, p.nodes.len());
        let folders = p.folders().unwrap();
        eprintln!("{} folders", folders.len());
        let mut n = 0;
        let mut with_body = 0;
        let mut atts = 0;
        let mut parsed = 0;
        p.each_message(&mut |m| {
            n += 1;
            let eml = to_eml(&m);
            if crate::parse::body(&eml).map(|b| b.text.is_some_and(|t| !t.trim().is_empty()) || b.html.is_some_and(|h| !h.trim().is_empty())).unwrap_or(false) {
                with_body += 1;
            }
            atts += m.attachments.len();
            if crate::parse::parse(&to_eml(&m)).is_some() {
                parsed += 1;
            }
            true
        })
        .unwrap();
        eprintln!("{n} messages, {with_body} with a body, {atts} attachments, {parsed} re-parsed as .eml");
        assert!(n > 0 && parsed == n);
    }

    #[test]
    #[ignore]
    fn dump_template() {
        let mut p = Pff::open(Path::new("tests/data/Empty.pst")).unwrap();
        let mut nids: Vec<u32> = p.nodes.keys().copied().collect();
        nids.sort();
        for nid in nids {
            let (d, s, par) = p.nodes[&nid];
            if d == 0 { eprintln!("{nid:#x} (empty)"); continue; }
            let blocks = p.data_blocks(d).unwrap();
            let sigc = blocks[0].get(3).copied().unwrap_or(0);
            let kind = if blocks[0].get(2) == Some(&0xEC) { sigc } else { 0 };
            match kind {
                0xBC => { let mut v: Vec<_> = p.props(d, s).unwrap().into_iter().collect(); v.sort_by_key(|x| x.0); eprintln!("{nid:#x} PC parent {par:#x}: {:?}", v.iter().map(|(k, v)| format!("{k:04x}={}", match v { Val::Str(x) => format!("{x:?}"), Val::Bin(b) => format!("bin{}", b.len()), Val::Int(i) => i.to_string(), Val::Bool(b) => b.to_string(), Val::Time(t) => format!("t{t}"), Val::Other => "?".into() })).collect::<Vec<_>>()); }
                0x7C => { let t = p.table(d, s).unwrap(); let info = { let h = Heap::new(p.data_blocks(d).unwrap()).unwrap(); let i = h.item(h.user_root()).unwrap().to_vec(); (0..i[1] as usize).map(|k| format!("{:08x}", u32le(&i, 22 + k * 8))).collect::<Vec<_>>() }; eprintln!("{nid:#x} TC rows {} cols {:?}", t.len(), info); }
                _ => eprintln!("{nid:#x} raw {} bytes: {:02x?}", blocks.iter().map(|b| b.len()).sum::<usize>(), &blocks[0][..blocks[0].len().min(32)]),
            }
        }
    }

    /// Structure of every contents table with more than 50 rows: CLEAR_PST=<file> cargo test --lib tc_layout -- --ignored --nocapture
    #[test]
    #[ignore]
    fn tc_layout() {
        let mut p = Pff::open(Path::new(&std::env::var("CLEAR_PST").unwrap())).unwrap();
        let mut nids: Vec<u32> = p.nodes.keys().copied().filter(|n| n & 0x1F == 0x0E).collect();
        nids.sort();
        for nid in nids {
            let (d, s, _) = p.nodes[&nid];
            if d == 0 { continue; }
            let blocks = p.data_blocks(d).unwrap();
            let h = Heap::new(blocks.clone()).unwrap();
            let i = h.item(h.user_root()).unwrap().to_vec();
            let rows = u32le(&i, 14);
            let ri = u32le(&i, 10);
            let n = p.table(d, s).map(|t| t.len()).unwrap_or(usize::MAX);
            if n < 50 { continue; }
            let subs = if s != 0 { p.subnodes(s).unwrap() } else { Default::default() };
            let mut sub_info = String::new();
            if rows & 0x1F != 0 {
                let (bid, _) = subs[&rows];
                let raw = p.block(bid).unwrap();
                let parts = p.data_blocks(bid).unwrap();
                sub_info = format!("matrix bid {bid:#x} first bytes {:02x?} blocks {:?}", &raw[..8.min(raw.len())], parts.iter().map(|b| b.len()).collect::<Vec<_>>());
            }
            let ri_hdr = h.item(ri).unwrap().to_vec();
            eprintln!("{nid:#x}: rows {n}, cols {}, ends {} {} {} {}, heap blocks {:?}, heap item counts {:?}", i[1], u16le(&i,2), u16le(&i,4), u16le(&i,6), u16le(&i,8),
                blocks.iter().map(|b| b.len()).collect::<Vec<_>>(), blocks.iter().map(|b| { let m = u16le(b, 0) as usize; (u16le(b, m), u16le(b, m + 2)) }).collect::<Vec<_>>());
            eprintln!("   heap hdr {:02x?} rowindex {ri:#x} bth {:02x?} rows hnid {rows:#x} {sub_info} subnodes {}", &blocks[0][..12], ri_hdr, subs.len());
            if blocks.len() > 1 { eprintln!("   block1 head {:02x?}", &blocks[1][..4]); }
            if blocks.len() > 8 { eprintln!("   block8 head {:02x?}", &blocks[8][..8]); }
        }
    }

    #[test]
    fn lzfu_and_rtf() {
        // [MS-OXRTFCP] Example 1 (vector from the compressed-rtf crate): compressed "{\rtf1\ansi\ansicpg1252\pard hello world}\r\n"
        let c: Vec<u8> = vec![
            0x2d, 0x00, 0x00, 0x00, 0x2b, 0x00, 0x00, 0x00, 0x4c, 0x5a, 0x46, 0x75, 0xf1, 0xc5, 0xc7, 0xa7, 0x03, 0x00, 0x0a, 0x00, 0x72, 0x63, 0x70, 0x67,
            0x31, 0x32, 0x35, 0x42, 0x32, 0x0a, 0xf3, 0x20, 0x68, 0x65, 0x6c, 0x09, 0x00, 0x20, 0x62, 0x77, 0x05, 0xb0, 0x6c, 0x64, 0x7d, 0x0a, 0x80, 0x0f, 0xa0,
        ];
        let rtf = String::from_utf8(lzfu(&c).unwrap()).unwrap();
        assert!(rtf.starts_with(r"{\rtf1\ansi\ansicpg1252\pard hello world}"), "{rtf}");
        let (h, t) = rtf_body(rtf.as_bytes());
        assert_eq!((h, t.as_deref()), (None, Some("hello world")));
        let enc: &[u8] = br"{\rtf1\ansi\fromhtml1 {\*\htmltag64 <p>}\htmlrtf {\htmlrtf0 Bun\'e3 ziua{\*\htmltag72 </p>}}";
        let (h, _) = rtf_body(enc);
        assert_eq!(h.as_deref(), Some("<p>Bun\u{e3} ziua</p>"));
    }
}
