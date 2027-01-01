//! Reads numpy's `.npy` arrays and the `.npz` archives `numpy.savez` writes.
//!
//! The measurement tables are kept in these formats and the planner reads them as they are. Only
//! what those files use is read: an archive whose members are stored without compression, and
//! little-endian arrays of numbers in C order.

use std::fmt;

/// Why a table could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The bytes end before the structure they announce.
    Truncated,
    /// Not a zip archive, or not an array file.
    NotThisFormat(&'static str),
    /// A member is compressed. `numpy.savez` stores, `savez_compressed` does not.
    Compressed(String),
    /// An element type this reader does not know.
    ElementType(String),
    /// The array is in Fortran order.
    FortranOrder,
    /// A member the planner needs is not in the archive.
    Missing(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Truncated => f.write_str("the file ends before the data it announces"),
            Error::NotThisFormat(what) => write!(f, "not {what}"),
            Error::Compressed(name) => write!(f, "member {name} is compressed; save the archive with numpy.savez"),
            Error::ElementType(descr) => write!(f, "element type {descr} is not read"),
            Error::FortranOrder => f.write_str("the array is in Fortran order"),
            Error::Missing(name) => write!(f, "no member named {name}"),
        }
    }
}

impl std::error::Error for Error {}

/// An array of numbers with its shape. Every element type is read into `f64`.
#[derive(Clone, Debug, PartialEq)]
pub struct Array {
    pub shape: Vec<usize>,
    /// Row after row.
    pub data: Vec<f64>,
}

impl Array {
    /// The one number of an array with a single element.
    pub fn scalar(&self) -> Option<f64> {
        (self.data.len() == 1).then(|| self.data[0])
    }

    /// Row `i` of an array of two dimensions.
    pub fn row(&self, i: usize) -> &[f64] {
        let width = self.shape.get(1).copied().unwrap_or(1);
        &self.data[i * width..(i + 1) * width]
    }
}

fn u16_at(bytes: &[u8], at: usize) -> Result<usize, Error> {
    let slice = bytes.get(at..at + 2).ok_or(Error::Truncated)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]) as usize)
}

fn u32_at(bytes: &[u8], at: usize) -> Result<usize, Error> {
    let slice = bytes.get(at..at + 4).ok_or(Error::Truncated)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize)
}

fn u64_at(bytes: &[u8], at: usize) -> Result<usize, Error> {
    let slice = bytes.get(at..at + 8).ok_or(Error::Truncated)?;
    let mut eight = [0u8; 8];
    eight.copy_from_slice(slice);
    usize::try_from(u64::from_le_bytes(eight)).map_err(|_| Error::Truncated)
}

/// One `.npy` file.
pub fn parse_npy(bytes: &[u8]) -> Result<Array, Error> {
    if bytes.get(..6) != Some(b"\x93NUMPY") {
        return Err(Error::NotThisFormat("a numpy array file"));
    }
    let major = *bytes.get(6).ok_or(Error::Truncated)?;
    let (header_len, header_at) = if major == 1 { (u16_at(bytes, 8)?, 10) } else { (u32_at(bytes, 8)?, 12) };
    let header = bytes.get(header_at..header_at + header_len).ok_or(Error::Truncated)?;
    let header = std::str::from_utf8(header).map_err(|_| Error::NotThisFormat("a numpy array file"))?;
    let field = |name: &str| -> Result<&str, Error> {
        let at = header.find(name).ok_or(Error::NotThisFormat("a numpy array file"))?;
        let rest = &header[at + name.len()..];
        Ok(rest.trim_start_matches([':', ' ']))
    };
    let descr = field("'descr'")?;
    let descr = descr.strip_prefix('\'').and_then(|rest| rest.split('\'').next()).unwrap_or("");
    if field("'fortran_order'")?.starts_with("True") {
        return Err(Error::FortranOrder);
    }
    let shape_text = field("'shape'")?;
    let inside = shape_text
        .strip_prefix('(')
        .and_then(|rest| rest.split(')').next())
        .ok_or(Error::NotThisFormat("a numpy array file"))?;
    let shape: Vec<usize> = inside
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().map_err(|_| Error::NotThisFormat("a numpy array file")))
        .collect::<Result<_, _>>()?;
    let count: usize = shape.iter().product();
    let body = &bytes[header_at + header_len..];
    let width = match descr {
        "<f8" | "<i8" | "<u8" => 8,
        "<f4" | "<i4" | "<u4" => 4,
        "<i2" | "<u2" => 2,
        "|b1" | "|u1" | "|i1" => 1,
        other => return Err(Error::ElementType(other.to_string())),
    };
    let body = body.get(..count * width).ok_or(Error::Truncated)?;
    let data = body
        .chunks_exact(width)
        .map(|chunk| match descr {
            "<f8" => f64::from_le_bytes(chunk.try_into().expect("eight bytes")),
            "<i8" => i64::from_le_bytes(chunk.try_into().expect("eight bytes")) as f64,
            "<u8" => u64::from_le_bytes(chunk.try_into().expect("eight bytes")) as f64,
            "<f4" => f64::from(f32::from_le_bytes(chunk.try_into().expect("four bytes"))),
            "<i4" => f64::from(i32::from_le_bytes(chunk.try_into().expect("four bytes"))),
            "<u4" => f64::from(u32::from_le_bytes(chunk.try_into().expect("four bytes"))),
            "<i2" => f64::from(i16::from_le_bytes(chunk.try_into().expect("two bytes"))),
            "<u2" => f64::from(u16::from_le_bytes(chunk.try_into().expect("two bytes"))),
            "|i1" => f64::from(chunk[0] as i8),
            _ => f64::from(chunk[0]),
        })
        .collect();
    Ok(Array { shape, data })
}

/// The arrays of one `.npz` archive, in the file's own order.
#[derive(Clone, Debug, Default)]
pub struct Npz {
    members: Vec<(String, Array)>,
}

impl Npz {
    /// Read an archive from its bytes. A member's name is its file name without `.npy`.
    pub fn parse(bytes: &[u8]) -> Result<Npz, Error> {
        const END: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
        const ENTRY: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
        const LOCAL: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
        if bytes.len() < 22 {
            return Err(Error::NotThisFormat("a zip archive"));
        }
        let end = (0..=bytes.len() - 22)
            .rev()
            .find(|&at| bytes[at..at + 4] == END)
            .ok_or(Error::NotThisFormat("a zip archive"))?;
        let entries = u16_at(bytes, end + 10)?;
        let mut at = u32_at(bytes, end + 16)?;
        if entries == 0xffff || at == 0xffff_ffff {
            return Err(Error::NotThisFormat("a zip archive under 4 GB with fewer than 65535 members"));
        }
        let mut members = Vec::with_capacity(entries);
        for _ in 0..entries {
            if bytes.get(at..at + 4) != Some(&ENTRY[..]) {
                return Err(Error::NotThisFormat("a zip archive"));
            }
            let method = u16_at(bytes, at + 10)?;
            let mut packed = u32_at(bytes, at + 20)?;
            let mut size = u32_at(bytes, at + 24)?;
            let name_len = u16_at(bytes, at + 28)?;
            let extra_len = u16_at(bytes, at + 30)?;
            let comment_len = u16_at(bytes, at + 32)?;
            let mut local = u32_at(bytes, at + 42)?;
            let name = bytes.get(at + 46..at + 46 + name_len).ok_or(Error::Truncated)?;
            let name = String::from_utf8_lossy(name).into_owned();
            // Sizes and offsets past 32 bits sit in an extra field, in this order.
            let mut extra_at = at + 46 + name_len;
            let extra_end = extra_at + extra_len;
            while extra_at + 4 <= extra_end {
                let (id, length) = (u16_at(bytes, extra_at)?, u16_at(bytes, extra_at + 2)?);
                if id == 1 {
                    let mut field = extra_at + 4;
                    for value in [&mut size, &mut packed, &mut local] {
                        if *value == 0xffff_ffff {
                            *value = u64_at(bytes, field)?;
                            field += 8;
                        }
                    }
                }
                extra_at += 4 + length;
            }
            at = extra_end + comment_len;
            if method != 0 || packed != size {
                return Err(Error::Compressed(name));
            }
            if bytes.get(local..local + 4) != Some(&LOCAL[..]) {
                return Err(Error::NotThisFormat("a zip archive"));
            }
            let data_at = local + 30 + u16_at(bytes, local + 26)? + u16_at(bytes, local + 28)?;
            let body = bytes.get(data_at..data_at + size).ok_or(Error::Truncated)?;
            let array = parse_npy(body)?;
            let name = name.strip_suffix(".npy").map(str::to_string).unwrap_or(name);
            members.push((name, array));
        }
        Ok(Npz { members })
    }

    /// The member of this name.
    pub fn get(&self, name: &str) -> Result<&Array, Error> {
        self.members
            .iter()
            .find(|(member, _)| member == name)
            .map(|(_, array)| array)
            .ok_or_else(|| Error::Missing(name.to_string()))
    }

    /// Members in the file's order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Array)> {
        self.members.iter().map(|(name, array)| (name.as_str(), array))
    }

    pub fn len(&self) -> usize {
        self.members.len()
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A version 1.0 array file of 64-bit floats.
    fn npy(shape: &str, values: &[f64]) -> Vec<u8> {
        let mut header = format!("{{'descr': '<f8', 'fortran_order': False, 'shape': {shape}, }}");
        while (10 + header.len() + 1) % 64 != 0 {
            header.push(' ');
        }
        header.push('\n');
        let mut out = b"\x93NUMPY\x01\x00".to_vec();
        out.extend((header.len() as u16).to_le_bytes());
        out.extend(header.as_bytes());
        for value in values {
            out.extend(value.to_le_bytes());
        }
        out
    }

    /// A zip archive of stored members, each local header carrying an extra field as numpy's do.
    fn zip(members: &[(&str, Vec<u8>)], method: u16) -> Vec<u8> {
        let mut out = Vec::new();
        let mut directory = Vec::new();
        for (name, body) in members {
            let local = out.len() as u32;
            let extra = [1u8, 0, 4, 0, 0, 0, 0, 0];
            out.extend([0x50, 0x4b, 0x03, 0x04]);
            out.extend([0u8; 22]);
            out.extend((name.len() as u16).to_le_bytes());
            out.extend((extra.len() as u16).to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(extra);
            out.extend(body);
            directory.extend([0x50, 0x4b, 0x01, 0x02]);
            directory.extend([0u8; 6]);
            directory.extend(method.to_le_bytes());
            directory.extend([0u8; 8]);
            directory.extend((body.len() as u32).to_le_bytes());
            directory.extend((body.len() as u32).to_le_bytes());
            directory.extend((name.len() as u16).to_le_bytes());
            directory.extend([0u8; 12]);
            directory.extend(local.to_le_bytes());
            directory.extend(name.as_bytes());
        }
        let directory_at = out.len() as u32;
        out.extend(&directory);
        out.extend([0x50, 0x4b, 0x05, 0x06]);
        out.extend([0u8; 4]);
        out.extend((members.len() as u16).to_le_bytes());
        out.extend((members.len() as u16).to_le_bytes());
        out.extend((directory.len() as u32).to_le_bytes());
        out.extend(directory_at.to_le_bytes());
        out.extend([0u8; 2]);
        out
    }

    #[test]
    fn reads_a_vector_a_scalar_and_a_table() {
        let vector = parse_npy(&npy("(3,)", &[1.5, -2.0, 4.25])).unwrap();
        assert_eq!(vector, Array { shape: vec![3], data: vec![1.5, -2.0, 4.25] });
        let scalar = parse_npy(&npy("()", &[7.0])).unwrap();
        assert_eq!((scalar.shape.len(), scalar.scalar()), (0, Some(7.0)));
        let table = parse_npy(&npy("(2, 2)", &[1.0, 2.0, 3.0, 4.0])).unwrap();
        assert_eq!((table.row(0), table.row(1)), (&[1.0, 2.0][..], &[3.0, 4.0][..]));
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        assert_eq!(parse_npy(b"not an array at all"), Err(Error::NotThisFormat("a numpy array file")));
        let mut short = npy("(3,)", &[1.0, 2.0, 3.0]);
        short.truncate(short.len() - 4);
        assert_eq!(parse_npy(&short), Err(Error::Truncated));
        let mut complex = npy("(1,)", &[1.0]);
        let at = complex.windows(3).position(|window| window == b"<f8").expect("the element type");
        complex[at + 1] = b'c';
        assert_eq!(parse_npy(&complex), Err(Error::ElementType("<c8".to_string())));
    }

    #[test]
    fn reads_an_archive_in_its_own_order() {
        let bytes = zip(&[("b/x.npy", npy("(2,)", &[1.0, 2.0])), ("a.npy", npy("()", &[3.0]))], 0);
        let archive = Npz::parse(&bytes).unwrap();
        let names: Vec<&str> = archive.iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["b/x", "a"]);
        assert_eq!(archive.get("b/x").unwrap().data, vec![1.0, 2.0]);
        assert_eq!(archive.get("a").unwrap().scalar(), Some(3.0));
        assert_eq!(archive.get("c").unwrap_err(), Error::Missing("c".to_string()));
    }

    #[test]
    fn refuses_a_compressed_member() {
        let bytes = zip(&[("a.npy", npy("()", &[3.0]))], 8);
        assert_eq!(Npz::parse(&bytes).unwrap_err(), Error::Compressed("a.npy".to_string()));
        assert_eq!(Npz::parse(b"short").unwrap_err(), Error::NotThisFormat("a zip archive"));
    }
}
