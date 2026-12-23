//! Bounded GGUF v2/v3 header reader (exact port of Hex's `src/transcription/gguf_header.rs`).
//! Inspects metadata and tensor table WITHOUT loading weights, checking alignment, tensor bounds,
//! and ggml quantization types before transcribe.cpp ever opens the file.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const MAGIC: &[u8; 4] = b"GGUF";
const MAX_KEYS: u64 = 1 << 20;
const MAX_TENSORS: u64 = 1 << 20;
const MAX_STRING: u64 = 1 << 24;
const MAX_ARRAY: u64 = 1 << 26;
const MAX_DIMS: u32 = 8;
const DEFAULT_ALIGNMENT: u64 = 32;

pub const SUPPORTED_TENSOR_TYPES: [(u32, &str); 4] = [
    (0, "F32"),
    (1, "F16"),
    (6, "Q5_0"),
    (8, "Q8_0"),
];

pub const K_QUANT_TENSOR_TYPES: [(u32, &str); 3] = [
    (12, "Q4_K"),
    (13, "Q5_K"),
    (14, "Q6_K"),
];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TensorTypes {
    pub k_quants: bool,
}

impl TensorTypes {
    pub const STANDARD: Self = Self { k_quants: false };
    pub const WITH_K_QUANTS: Self = Self { k_quants: true };

    pub fn allows(self, kind: u32) -> bool {
        SUPPORTED_TENSOR_TYPES.iter().any(|(id, _)| *id == kind)
            || (self.k_quants && K_QUANT_TENSOR_TYPES.iter().any(|(id, _)| *id == kind))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GgufHeader {
    pub version: u32,
    pub strings: BTreeMap<String, String>,
    pub bools: BTreeMap<String, bool>,
    pub string_arrays: BTreeMap<String, Vec<String>>,
    pub tensor_types: BTreeMap<u32, usize>,
    pub data_end: u64,
    pub tensor_bytes: u64,
}

impl GgufHeader {
    pub fn string(&self, key: &str) -> Option<&str> {
        self.strings
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.trim().is_empty())
    }

    pub fn bool(&self, key: &str) -> bool {
        self.bools.get(key).copied().unwrap_or(false)
    }

    pub fn unsupported_tensor_types(&self, types: TensorTypes) -> Vec<String> {
        self.tensor_types
            .iter()
            .filter(|(kind, _)| !types.allows(**kind))
            .map(|(kind, count)| format!("{} ({count})", type_name(*kind)))
            .collect()
    }

    pub fn uses_k_quants(&self) -> bool {
        K_QUANT_TENSOR_TYPES
            .iter()
            .any(|(kind, _)| self.tensor_types.contains_key(kind))
    }
}

pub fn read_gguf_header(path: &Path) -> Result<GgufHeader, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let length = file.metadata().map_err(|e| e.to_string())?.len();
    let mut reader = Reader {
        inner: BufReader::new(file),
    };
    let header = reader.header()?;
    if header.data_end > length {
        return Err(format!(
            "File is cut short: tensors need {} bytes, file has {length}",
            header.data_end
        ));
    }
    Ok(header)
}

struct Reader<R> {
    inner: R,
}

impl<R: Read + Seek> Reader<R> {
    fn header(&mut self) -> Result<GgufHeader, String> {
        let mut magic = [0u8; 4];
        self.inner
            .read_exact(&mut magic)
            .map_err(|_| "Not a GGUF file".to_string())?;
        if &magic != MAGIC {
            return Err("Not a GGUF file".into());
        }
        let version = self.u32()?;
        if !(2..=3).contains(&version) {
            return Err(format!("Unsupported GGUF version {version} (expected 2 or 3)"));
        }
        let tensors = self.u64()?;
        let keys = self.u64()?;
        if tensors > MAX_TENSORS || keys > MAX_KEYS {
            return Err("GGUF header is too large to be a speech model".into());
        }
        let mut header = GgufHeader {
            version,
            ..Default::default()
        };
        let mut alignment = DEFAULT_ALIGNMENT;
        for _ in 0..keys {
            let key = self.string()?;
            let kind = self.u32()?;
            match kind {
                8 => {
                    let val = self.string()?;
                    header.strings.insert(key, val);
                }
                7 => {
                    let val = self.u8()? != 0;
                    header.bools.insert(key, val);
                }
                4 => {
                    let val = self.u32()?;
                    if key == "general.alignment" {
                        alignment = u64::from(val);
                    }
                }
                9 => {
                    let item = self.u32()?;
                    let count = self.u64()?;
                    if count > MAX_ARRAY {
                        return Err(format!("Metadata array '{key}' is too long"));
                    }
                    if item == 8 {
                        let mut vals = Vec::with_capacity(count.min(256) as usize);
                        for _ in 0..count {
                            vals.push(self.string()?);
                        }
                        header.string_arrays.insert(key, vals);
                    } else {
                        for _ in 0..count {
                            self.skip_value(item)?;
                        }
                    }
                }
                other => self.skip_value(other)?,
            }
        }
        if alignment == 0 || !alignment.is_power_of_two() {
            return Err(format!("Invalid general.alignment ({alignment})"));
        }
        let mut extent = 0u64;
        for _ in 0..tensors {
            let name = self.string()?;
            let dims = self.u32()?;
            if dims == 0 || dims > MAX_DIMS {
                return Err(format!("Tensor '{name}' has invalid dimension count {dims}"));
            }
            let mut elems = 1u64;
            for _ in 0..dims {
                elems = elems
                    .checked_mul(self.u64()?)
                    .ok_or_else(|| format!("Tensor '{name}' overflows size"))?;
            }
            let kind = self.u32()?;
            let offset = self.u64()?;
            *header.tensor_types.entry(kind).or_default() += 1;
            if let Some(bytes) = tensor_bytes(kind, elems) {
                extent = extent.max(
                    offset
                        .checked_add(bytes)
                        .ok_or_else(|| format!("Tensor '{name}' out of range"))?,
                );
            }
        }
        let pos = self.inner.stream_position().map_err(|e| e.to_string())?;
        let data_start = pos.div_ceil(alignment) * alignment;
        header.data_end = data_start + extent;
        header.tensor_bytes = extent;
        Ok(header)
    }

    fn skip_value(&mut self, kind: u32) -> Result<(), String> {
        let width = match kind {
            0 | 1 | 7 => 1,
            2 | 3 => 2,
            4..=6 => 4,
            10..=12 => 8,
            8 => {
                let len = self.u64()?;
                if len > MAX_STRING {
                    return Err("Metadata string too long".into());
                }
                return self.skip(len);
            }
            9 => {
                let item = self.u32()?;
                let count = self.u64()?;
                if count > MAX_ARRAY {
                    return Err("Metadata array too long".into());
                }
                for _ in 0..count {
                    self.skip_value(item)?;
                }
                return Ok(());
            }
            other => return Err(format!("Unknown GGUF metadata type {other}")),
        };
        self.skip(width)
    }

    fn skip(&mut self, bytes: u64) -> Result<(), String> {
        let off = i64::try_from(bytes).map_err(|_| "Corrupt GGUF header".to_string())?;
        self.inner
            .seek(SeekFrom::Current(off))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn string(&mut self) -> Result<String, String> {
        let len = self.u64()?;
        if len > MAX_STRING {
            return Err("GGUF string too long".into());
        }
        let mut buf = vec![0u8; usize::try_from(len).map_err(|_| "Length overflow")?];
        self.inner
            .read_exact(&mut buf)
            .map_err(|_| "GGUF header cut short".to_string())?;
        String::from_utf8(buf).map_err(|_| "GGUF header holds non-UTF-8 text".into())
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.array::<1>()?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let mut buf = [0u8; N];
        self.inner
            .read_exact(&mut buf)
            .map_err(|_| "GGUF header cut short".to_string())?;
        Ok(buf)
    }
}

fn tensor_bytes(kind: u32, elems: u64) -> Option<u64> {
    match kind {
        0 => elems.checked_mul(4),
        1 => elems.checked_mul(2),
        6 => elems.div_ceil(32).checked_mul(22), // Q5_0: 2B scale + 4B high + 16B low
        8 => elems.div_ceil(32).checked_mul(34), // Q8_0: 2B scale + 32B int8
        12 => elems.div_ceil(256).checked_mul(144),
        13 => elems.div_ceil(256).checked_mul(176),
        14 => elems.div_ceil(256).checked_mul(210),
        _ => None,
    }
}

fn type_name(kind: u32) -> String {
    const NAMES: [&str; 31] = [
        "F32", "F16", "Q4_0", "Q4_1", "Q4_2", "Q4_3", "Q5_0", "Q5_1", "Q8_0", "Q8_1", "Q2_K",
        "Q3_K", "Q4_K", "Q5_K", "Q6_K", "Q8_K", "IQ2_XXS", "IQ2_XS", "IQ3_XXS", "IQ1_S", "IQ4_NL",
        "IQ3_S", "IQ2_S", "IQ4_XS", "I8", "I16", "I32", "I64", "F64", "IQ1_M", "BF16",
    ];
    NAMES
        .get(kind as usize)
        .map_or_else(|| format!("type {kind}"), |n| (*n).to_string())
}

pub fn compression_label(header: &GgufHeader) -> &'static str {
    let mut best = (0usize, "F32");
    for &(id, name) in &SUPPORTED_TENSOR_TYPES {
        let c = header.tensor_types.get(&id).copied().unwrap_or(0);
        if c > best.0 {
            best = (c, name);
        }
    }
    for &(id, name) in &K_QUANT_TENSOR_TYPES {
        let c = header.tensor_types.get(&id).copied().unwrap_or(0);
        if c > best.0 {
            best = (c, name);
        }
    }
    best.1
}
