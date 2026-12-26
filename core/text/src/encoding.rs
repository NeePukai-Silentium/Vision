use std::io;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1251,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ending {
    #[default]
    CrLf,
    Lf,
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Windows1251 => "Windows-1251",
        }
    }
}

impl Ending {
    pub fn label(self) -> &'static str {
        match self {
            Self::CrLf => "CRLF",
            Self::Lf => "LF",
        }
    }
}

const CP1251: &str = "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—�™љ›њќћџ\u{a0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{ad}®Ї°±Ііґµ¶·ё№є»јЅѕї";

fn char_1251(byte: u8) -> char {
    match byte {
        0..=127 => char::from(byte),
        192..=255 => char::from_u32(0x410 + u32::from(byte - 192)).expect("Cyrillic letters"),
        _ => CP1251.chars().nth(usize::from(byte - 128)).expect("Windows-1251 table"),
    }
}

pub fn decode(bytes: &[u8]) -> io::Result<(String, Encoding, Ending)> {
    let utf16 = |data: &[u8], big_endian: bool| -> io::Result<String> {
        if !data.len().is_multiple_of(2) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Неполный символ UTF-16"));
        }
        let units: Vec<_> = data
            .chunks_exact(2)
            .map(|part| {
                let pair = [part[0], part[1]];
                if big_endian { u16::from_be_bytes(pair) } else { u16::from_le_bytes(pair) }
            })
            .collect();
        String::from_utf16(&units).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    };
    let (text, encoding) = if let Some(data) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (String::from_utf8(data.to_vec()).map_err(io::Error::other)?, Encoding::Utf8Bom)
    } else if let Some(data) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (utf16(data, false)?, Encoding::Utf16Le)
    } else if let Some(data) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (utf16(data, true)?, Encoding::Utf16Be)
    } else if bytes.iter().take(8192).any(|&byte| byte == 0) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Это не текстовый файл"));
    } else if let Ok(text) = std::str::from_utf8(bytes) {
        (text.to_owned(), Encoding::Utf8)
    } else if bytes.contains(&0x98) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Неизвестная кодировка"));
    } else {
        (bytes.iter().copied().map(char_1251).collect(), Encoding::Windows1251)
    };
    let total_lines = text.bytes().filter(|&byte| byte == b'\n').count();
    let crlf_lines = text.as_bytes().windows(2).filter(|pair| *pair == b"\r\n").count();
    let ending = if total_lines > 0 && crlf_lines * 2 < total_lines { Ending::Lf } else { Ending::CrLf };
    Ok((text.replace("\r\n", "\n"), encoding, ending))
}

pub fn encode(text: &str, encoding: Encoding, ending: Ending) -> io::Result<Vec<u8>> {
    let text = text.replace("\r\n", "\n");
    let text = match ending {
        Ending::Lf => text,
        Ending::CrLf => text.replace('\n', "\r\n"),
    };
    Ok(match encoding {
        Encoding::Utf8 => text.into_bytes(),
        Encoding::Utf8Bom => [b"\xEF\xBB\xBF".as_slice(), text.as_bytes()].concat(),
        Encoding::Utf16Le => [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect(),
        Encoding::Utf16Be => [0xFE, 0xFF].into_iter().chain(text.encode_utf16().flat_map(u16::to_be_bytes)).collect(),
        Encoding::Windows1251 => text
            .chars()
            .map(|ch| {
                let value = ch as u32;
                match value {
                    0..=127 => Ok(value as u8),
                    0x410..=0x44f => Ok((value - 0x410) as u8 + 192),
                    _ => CP1251
                        .chars()
                        .position(|c| c == ch && c != '\u{fffd}')
                        .map(|i| i as u8 + 128)
                        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("Символ «{ch}» отсутствует в Windows-1251"))),
                }
            })
            .collect::<io::Result<_>>()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings_and_endings_round_trip() {
        for encoding in [Encoding::Utf8, Encoding::Utf8Bom, Encoding::Utf16Le, Encoding::Utf16Be, Encoding::Windows1251] {
            for ending in [Ending::CrLf, Ending::Lf] {
                let input = "Ёж, привет!\nТекст № 2\n";
                let bytes = encode(input, encoding, ending).unwrap();
                assert_eq!(decode(&bytes).unwrap(), (input.to_string(), encoding, ending));
            }
        }
        assert!(encode("😀", Encoding::Windows1251, Ending::Lf).is_err());
        assert!(decode(b"\0binary").is_err());
    }
}
