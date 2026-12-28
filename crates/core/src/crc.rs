//! Checksums: CRC-32 (IEEE) for packets and contents, CRC-16 (CCITT) for headers.

const fn table32() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static T32: [u32; 256] = table32();

/// Continue a CRC-32 over more data. Start from 0.
pub fn crc32_more(crc: u32, data: &[u8]) -> u32 {
    !data.iter().fold(!crc, |c, &b| {
        T32[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8)
    })
}

pub fn crc32(data: &[u8]) -> u32 {
    crc32_more(0, data)
}

pub fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0xFFFF, |mut c, &b| {
        c ^= (b as u16) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 };
        }
        c
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn check_values() {
        assert_eq!(super::crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(super::crc16(b"123456789"), 0x29B1);
        let (a, b) = b"123456789".split_at(4);
        assert_eq!(super::crc32_more(super::crc32(a), b), 0xCBF4_3926);
    }
}
