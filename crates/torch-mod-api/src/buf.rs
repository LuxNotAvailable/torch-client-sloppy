//! Java's `FriendlyByteBuf`, for reading a mod's own packets
//! ([`crate::Plugin::payload`]) and writing the ones it sends
//! ([`crate::host::send_to_server`]): big-endian numbers, VarInts,
//! strings, packed block positions, UUIDs and network NBT (as JSON, the way
//! [`crate::BlockEntityView::nbt`] has it; read only).

use serde_json::{Map, Value};

/// Reads a payload front to back; every read is `None` past its end.
pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Reader<'a> {
        Reader { bytes, at: 0 }
    }

    /// Bytes not read yet.
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.at
    }

    pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let slice = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(slice)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }

    pub fn u8(&mut self) -> Option<u8> {
        Some(self.array::<1>()?[0])
    }

    pub fn bool(&mut self) -> Option<bool> {
        Some(self.u8()? != 0)
    }

    pub fn i16(&mut self) -> Option<i16> {
        Some(i16::from_be_bytes(self.array()?))
    }

    pub fn i32(&mut self) -> Option<i32> {
        Some(i32::from_be_bytes(self.array()?))
    }

    pub fn i64(&mut self) -> Option<i64> {
        Some(i64::from_be_bytes(self.array()?))
    }

    pub fn f32(&mut self) -> Option<f32> {
        Some(f32::from_be_bytes(self.array()?))
    }

    pub fn f64(&mut self) -> Option<f64> {
        Some(f64::from_be_bytes(self.array()?))
    }

    /// `readVarInt`.
    pub fn varint(&mut self) -> Option<i32> {
        let mut value = 0u32;
        for i in 0..5 {
            let b = self.u8()?;
            value |= u32::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                return Some(value as i32);
            }
        }
        None
    }

    /// `readVarLong`.
    pub fn varlong(&mut self) -> Option<i64> {
        let mut value = 0u64;
        for i in 0..10 {
            let b = self.u8()?;
            value |= u64::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                return Some(value as i64);
            }
        }
        None
    }

    /// `readUtf`: a VarInt length, then UTF-8.
    pub fn string(&mut self) -> Option<String> {
        let len = usize::try_from(self.varint()?).ok()?;
        String::from_utf8(self.bytes(len)?.to_vec()).ok()
    }

    /// `readResourceLocation`, as `ns:path`.
    pub fn identifier(&mut self) -> Option<String> {
        self.string()
    }

    /// `readBlockPos`: x, y and z packed in one long.
    pub fn block_pos(&mut self) -> Option<[i32; 3]> {
        let v = self.i64()?;
        Some([
            (v >> 38) as i32,
            (v << 52 >> 52) as i32,
            (v << 26 >> 38) as i32,
        ])
    }

    /// `readUUID`: two longs.
    pub fn uuid(&mut self) -> Option<u128> {
        let hi = self.i64()? as u64;
        let lo = self.i64()? as u64;
        Some((u128::from(hi) << 64) | u128::from(lo))
    }

    /// `readNbt`: network NBT (a nameless root tag) as JSON; `Null` for none.
    pub fn nbt(&mut self) -> Option<Value> {
        let kind = self.u8()?;
        if kind == 0 {
            return Some(Value::Null);
        }
        self.nbt_payload(kind, 0)
    }

    /// `DataInput.readUTF`: a u16 byte length, then modified UTF-8 (UTF-16
    /// units, NUL as `C0 80`). Malformed bytes fail the read, as Java
    /// throws; a lone surrogate becomes U+FFFD (Rust strings can't hold it).
    fn nbt_string(&mut self) -> Option<String> {
        let len = u16::from_be_bytes(self.array()?) as usize;
        let mut b = self.bytes(len)?.iter().copied();
        let mut units = Vec::with_capacity(len);
        while let Some(c) = b.next() {
            let mut tail = || {
                b.next()
                    .filter(|t| t & 0xC0 == 0x80)
                    .map(|t| u16::from(t & 0x3F))
            };
            units.push(match c >> 4 {
                0..=7 => u16::from(c),
                12 | 13 => u16::from(c & 0x1F) << 6 | tail()?,
                14 => u16::from(c & 0x0F) << 12 | tail()? << 6 | tail()?,
                _ => return None,
            });
        }
        Some(String::from_utf16_lossy(&units))
    }

    fn count(&mut self) -> Option<usize> {
        usize::try_from(self.i32()?).ok()
    }

    fn nbt_payload(&mut self, kind: u8, depth: u32) -> Option<Value> {
        if depth > 64 {
            return None;
        }
        // JSON has no NaN or infinity: that tag reads as `Null`, the rest
        // survives.
        let number = |v: f64| serde_json::Number::from_f64(v).map_or(Value::Null, Value::Number);
        Some(match kind {
            1 => Value::from(self.u8()? as i8),
            2 => Value::from(self.i16()?),
            3 => Value::from(self.i32()?),
            4 => Value::from(self.i64()?),
            5 => number(f64::from(self.f32()?)),
            6 => number(self.f64()?),
            7 => {
                let n = self.count()?;
                Value::Array(
                    self.bytes(n)?
                        .iter()
                        .map(|b| Value::from(*b as i8))
                        .collect(),
                )
            }
            8 => Value::String(self.nbt_string()?),
            9 => {
                let element = self.u8()?;
                let n = self.count()?;
                let mut out = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    out.push(self.nbt_payload(element, depth + 1)?);
                }
                Value::Array(out)
            }
            10 => {
                let mut map = Map::new();
                loop {
                    let tag = self.u8()?;
                    if tag == 0 {
                        break;
                    }
                    let name = self.nbt_string()?;
                    let value = self.nbt_payload(tag, depth + 1)?;
                    map.insert(name, value);
                }
                Value::Object(map)
            }
            11 => {
                let n = self.count()?;
                let mut out = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    out.push(Value::from(self.i32()?));
                }
                Value::Array(out)
            }
            12 => {
                let n = self.count()?;
                let mut out = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    out.push(Value::from(self.i64()?));
                }
                Value::Array(out)
            }
            _ => return None,
        })
    }
}

/// An NBT tag to write ([`Writer::nbt`]), typed as Java's `Tag`s are (JSON,
/// what [`Reader::nbt`] gives, can't tell a byte from an int).
#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    /// Elements of one type (Java's `ListTag`; [`Writer::nbt`] skips any
    /// not of the first's type, as `ListTag.add` refuses them).
    List(Vec<Tag>),
    /// Entries in order (Java's `CompoundTag`).
    Compound(Vec<(String, Tag)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    /// A `CompoundTag` from `(name, tag)` pairs:
    /// `Tag::compound([("action", Tag::from("sort"))])`.
    pub fn compound<K: Into<String>>(entries: impl IntoIterator<Item = (K, Tag)>) -> Tag {
        Tag::Compound(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    fn id(&self) -> u8 {
        match self {
            Tag::Byte(_) => 1,
            Tag::Short(_) => 2,
            Tag::Int(_) => 3,
            Tag::Long(_) => 4,
            Tag::Float(_) => 5,
            Tag::Double(_) => 6,
            Tag::ByteArray(_) => 7,
            Tag::String(_) => 8,
            Tag::List(_) => 9,
            Tag::Compound(_) => 10,
            Tag::IntArray(_) => 11,
            Tag::LongArray(_) => 12,
        }
    }
}

impl From<&str> for Tag {
    fn from(v: &str) -> Tag {
        Tag::String(v.to_owned())
    }
}

impl From<String> for Tag {
    fn from(v: String) -> Tag {
        Tag::String(v)
    }
}

macro_rules! tag_from {
    ($($t:ty => $v:ident),*) => {$(
        impl From<$t> for Tag {
            fn from(v: $t) -> Tag {
                Tag::$v(v)
            }
        }
    )*};
}
tag_from!(i8 => Byte, i16 => Short, i32 => Int, i64 => Long, f32 => Float, f64 => Double);

impl From<bool> for Tag {
    /// Java's `putBoolean`: a byte.
    fn from(v: bool) -> Tag {
        Tag::Byte(i8::from(v))
    }
}

/// Writes a payload front to back, as `FriendlyByteBuf.write*` do.
#[derive(Clone, Debug, Default)]
pub struct Writer {
    pub bytes: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.bytes.push(v);
        self
    }

    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(u8::from(v))
    }

    pub fn i16(&mut self, v: i16) -> &mut Self {
        self.bytes.extend(v.to_be_bytes());
        self
    }

    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.bytes.extend(v.to_be_bytes());
        self
    }

    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.bytes.extend(v.to_be_bytes());
        self
    }

    pub fn f32(&mut self, v: f32) -> &mut Self {
        self.bytes.extend(v.to_be_bytes());
        self
    }

    pub fn f64(&mut self, v: f64) -> &mut Self {
        self.bytes.extend(v.to_be_bytes());
        self
    }

    pub fn varint(&mut self, v: i32) -> &mut Self {
        let mut v = v as u32;
        loop {
            if v & !0x7F == 0 {
                self.bytes.push(v as u8);
                return self;
            }
            self.bytes.push((v as u8 & 0x7F) | 0x80);
            v >>= 7;
        }
    }

    pub fn varlong(&mut self, v: i64) -> &mut Self {
        let mut v = v as u64;
        loop {
            if v & !0x7F == 0 {
                self.bytes.push(v as u8);
                return self;
            }
            self.bytes.push((v as u8 & 0x7F) | 0x80);
            v >>= 7;
        }
    }

    /// `writeUtf`: a VarInt length in bytes, then UTF-8. Java throws past
    /// 32767 UTF-16 units; here that's a debug assert, and the server
    /// rejects the packet.
    pub fn string(&mut self, v: &str) -> &mut Self {
        debug_assert!(
            v.encode_utf16().count() <= 32767,
            "writeUtf: string too big (max 32767 characters)"
        );
        self.varint(v.len() as i32);
        self.bytes.extend(v.as_bytes());
        self
    }

    pub fn identifier(&mut self, v: &str) -> &mut Self {
        self.string(v)
    }

    /// `writeBlockPos`: x, y and z packed in one long.
    pub fn block_pos(&mut self, [x, y, z]: [i32; 3]) -> &mut Self {
        let v = ((i64::from(x) & 0x3FF_FFFF) << 38)
            | ((i64::from(z) & 0x3FF_FFFF) << 12)
            | (i64::from(y) & 0xFFF);
        self.i64(v)
    }

    /// `writeUUID`: two longs.
    pub fn uuid(&mut self, v: u128) -> &mut Self {
        self.i64((v >> 64) as i64).i64(v as i64)
    }

    /// `writeNbt` (`ByteBufCodecs.COMPOUND_TAG`, `TRUSTED_TAG`): network
    /// NBT, the root's type then its payload, no name.
    pub fn nbt(&mut self, tag: &Tag) -> &mut Self {
        self.u8(tag.id());
        self.nbt_payload(tag)
    }

    /// `writeNbt(null)`: no tag.
    pub fn nbt_none(&mut self) -> &mut Self {
        self.u8(0)
    }

    /// `DataOutput.writeUTF`: modified UTF-8 (UTF-16 units, NUL as
    /// `C0 80`). Java throws past 65535 bytes; this cuts the string at the
    /// last whole character that fits, so the stream stays readable.
    fn nbt_string(&mut self, v: &str) -> &mut Self {
        let mut out = Vec::with_capacity(v.len());
        for ch in v.chars() {
            let at = out.len();
            for u in ch.encode_utf16(&mut [0; 2]) {
                let u = *u as u32;
                match u {
                    1..=0x7F => out.push(u as u8),
                    0 | 0x80..=0x7FF => {
                        out.extend([0xC0 | (u >> 6) as u8, 0x80 | (u & 0x3F) as u8])
                    }
                    _ => out.extend([
                        0xE0 | (u >> 12) as u8,
                        0x80 | ((u >> 6) & 0x3F) as u8,
                        0x80 | (u & 0x3F) as u8,
                    ]),
                }
            }
            if out.len() > usize::from(u16::MAX) {
                out.truncate(at);
                break;
            }
        }
        self.bytes.extend((out.len() as u16).to_be_bytes());
        self.bytes.extend(out);
        self
    }

    fn nbt_payload(&mut self, tag: &Tag) -> &mut Self {
        match tag {
            Tag::Byte(v) => self.u8(*v as u8),
            Tag::Short(v) => self.i16(*v),
            Tag::Int(v) => self.i32(*v),
            Tag::Long(v) => self.i64(*v),
            Tag::Float(v) => self.f32(*v),
            Tag::Double(v) => self.f64(*v),
            Tag::ByteArray(v) => {
                self.i32(v.len() as i32);
                self.bytes.extend(v.iter().map(|b| *b as u8));
                self
            }
            Tag::String(v) => self.nbt_string(v),
            Tag::List(v) => {
                // An empty list is of `END`, as Java writes it.
                let id = v.first().map_or(0, Tag::id);
                let same = || v.iter().filter(move |t| t.id() == id);
                debug_assert!(same().count() == v.len(), "a ListTag holds one tag type");
                self.u8(id);
                self.i32(same().count() as i32);
                for t in same() {
                    self.nbt_payload(t);
                }
                self
            }
            Tag::Compound(entries) => {
                for (name, t) in entries {
                    self.u8(t.id());
                    self.nbt_string(name);
                    self.nbt_payload(t);
                }
                self.u8(0)
            }
            Tag::IntArray(v) => {
                self.i32(v.len() as i32);
                for i in v {
                    self.i32(*i);
                }
                self
            }
            Tag::LongArray(v) => {
                self.i32(v.len() as i32);
                for i in v {
                    self.i64(*i);
                }
                self
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_friendly_byte_buf_writes() {
        let mut bytes = vec![0xAC, 0x02]; // VarInt 300
        bytes.extend([3, b'a', b':', b'b']); // "a:b"
        // BlockPos(-5, 64, 7).
        let packed: i64 = ((-5i64 & 0x3FF_FFFF) << 38) | ((7i64 & 0x3FF_FFFF) << 12) | (64 & 0xFFF);
        bytes.extend(packed.to_be_bytes());
        // NBT {n: 2}: compound, int tag "n" = 2, end.
        bytes.extend([10, 3, 0, 1, b'n', 0, 0, 0, 2, 0]);
        let mut r = Reader::new(&bytes);
        assert_eq!(r.varint(), Some(300));
        assert_eq!(r.identifier().as_deref(), Some("a:b"));
        assert_eq!(r.block_pos(), Some([-5, 64, 7]));
        assert_eq!(r.nbt(), Some(serde_json::json!({"n": 2})));
        assert_eq!(r.remaining(), 0);
        assert_eq!(r.u8(), None);
    }

    #[test]
    fn writes_what_the_reader_reads() {
        let mut w = Writer::new();
        w.varint(300)
            .varint(-1)
            .identifier("a:b")
            .block_pos([-5, 64, 7])
            .bool(true)
            .uuid(7 << 64 | 9)
            .f32(1.5);
        let bytes = w.into_bytes();
        let mut r = Reader::new(&bytes);
        assert_eq!(r.varint(), Some(300));
        assert_eq!(r.varint(), Some(-1));
        assert_eq!(r.identifier().as_deref(), Some("a:b"));
        assert_eq!(r.block_pos(), Some([-5, 64, 7]));
        assert_eq!(r.bool(), Some(true));
        assert_eq!(r.uuid(), Some(7 << 64 | 9));
        assert_eq!(r.f32(), Some(1.5));
        assert_eq!(r.remaining(), 0);
    }

    /// Sophisticated's `sendToServer(data -> data.putString("action",
    /// "sort"))`: network NBT as Java writes it, and read back.
    #[test]
    fn writes_network_nbt() {
        let mut w = Writer::new();
        w.nbt(&Tag::compound([("action", Tag::from("sort"))]));
        let mut want = vec![10, 8, 0, 6];
        want.extend(b"action");
        want.extend([0, 4]);
        want.extend(b"sort");
        want.push(0);
        assert_eq!(w.bytes, want);

        let mut w = Writer::new();
        w.nbt(&Tag::compound([
            ("n", Tag::Int(5)),
            ("l", Tag::List(vec![Tag::Short(1), Tag::Short(2)])),
            ("e", Tag::List(vec![])),
            ("b", Tag::from(true)),
        ]));
        let read = Reader::new(&w.bytes).nbt().unwrap();
        assert_eq!(
            read,
            serde_json::json!({"n": 5, "l": [1, 2], "e": [], "b": 1})
        );
        let mut w = Writer::new();
        w.nbt_none();
        assert_eq!(Reader::new(&w.bytes).nbt(), Some(Value::Null));
    }

    /// `DataOutputStream.writeUTF("a\0é😀")`: NUL as C0 80, the emoji as
    /// two 3-byte surrogates, 11 bytes.
    #[test]
    fn nbt_strings_are_modified_utf8() {
        let want = [
            0, 11, b'a', 0xC0, 0x80, 0xC3, 0xA9, 0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80,
        ];
        let mut w = Writer::new();
        w.nbt_string("a\0é😀");
        assert_eq!(w.bytes, want);
        assert_eq!(Reader::new(&want).nbt_string().as_deref(), Some("a\0é😀"));
        // Java's readUTF also takes a raw 0 byte; a bad continuation throws.
        assert_eq!(Reader::new(&[0, 1, 0]).nbt_string().as_deref(), Some("\0"));
        assert_eq!(Reader::new(&[0, 2, 0xC3, 0x41]).nbt_string(), None);
        // Over 65535 bytes Java throws; this cuts at a whole character.
        let mut w = Writer::new();
        w.nbt_string(&"é".repeat(40_000));
        assert_eq!(w.bytes.len(), 2 + 65534);
        assert_eq!(&w.bytes[..2], &[0xFF, 0xFE]);
    }

    /// A NaN float tag reads as `Null`; the compound around it survives.
    #[test]
    fn non_finite_numbers_read_as_null() {
        let mut w = Writer::new();
        w.nbt(&Tag::compound([
            ("f", Tag::from(f32::NAN)),
            ("d", Tag::from(f64::INFINITY)),
            ("n", Tag::from(3i64)),
        ]));
        let read = Reader::new(&w.bytes).nbt().unwrap();
        assert_eq!(read, serde_json::json!({"f": null, "d": null, "n": 3}));
    }

    /// `ListTag.add` refuses a second type: a mixed list asserts in debug and
    /// writes only the first type's tags in release.
    #[test]
    #[cfg_attr(debug_assertions, should_panic(expected = "one tag type"))]
    fn mixed_lists_keep_the_first_type() {
        let mut w = Writer::new();
        w.nbt(&Tag::List(vec![Tag::Int(1), Tag::from("x"), Tag::Int(2)]));
        assert_eq!(Reader::new(&w.bytes).nbt(), Some(serde_json::json!([1, 2])));
    }
}
