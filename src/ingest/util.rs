/// Folds common Latin diacritics to ASCII lowercase for resilient lookup of PoE 2 names
/// such as `Mjölner` and `The Mórrigan's Balance`.
pub fn fold_diacritics_lower(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => {
                out.push('a')
            }
            'Æ' | 'æ' => out.push_str("ae"),
            'Ç' | 'ç' => out.push('c'),
            'È' | 'É' | 'Ê' | 'Ë' | 'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'Ì' | 'Í' | 'Î' | 'Ï' | 'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'Ð' | 'ð' => out.push('d'),
            'Ñ' | 'ñ' => out.push('n'),
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => {
                out.push('o')
            }
            'Œ' | 'œ' => out.push_str("oe"),
            'Ù' | 'Ú' | 'Û' | 'Ü' | 'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'Ý' | 'ý' | 'ÿ' => out.push('y'),
            'Þ' | 'þ' => out.push_str("th"),
            'ß' => out.push_str("ss"),
            '’' | '‘' => out.push('\''),
            other => {
                for lc in other.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

/// Appends `value` unless it is empty or already listed.
pub(crate) fn push_unique(list: &mut Vec<String>, value: &str) {
    if !value.is_empty() && !list.iter().any(|existing| existing == value) {
        list.push(value.to_string());
    }
}

/// Strips PoE 2 `data.json` tooltip markup from passive stat lines:
/// - `[Key|Display]` -> `Display`
/// - `[Term]` -> `Term`
/// - `<tag>{Inner}` -> `Inner`
pub fn clean_skilltree_stat_text(input: &str) -> String {
    if !input.contains('[') && !input.contains('<') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    clean_stat_text_into(input, &mut out);
    out
}

fn clean_stat_text_into(input: &str, out: &mut String) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut seg_start = 0;

    while i < len {
        match bytes[i] {
            b'[' => {
                if let Some(close_rel) = bytes[i + 1..].iter().position(|&b| b == b']') {
                    out.push_str(&input[seg_start..i]);
                    let close = i + 1 + close_rel;
                    let inner = &input[i + 1..close];
                    let chosen = match inner.split_once('|') {
                        Some((_, display)) => display,
                        None => inner,
                    };
                    if chosen.contains('<') {
                        clean_stat_text_into(chosen, out);
                    } else {
                        out.push_str(chosen);
                    }
                    i = close + 1;
                    seg_start = i;
                    continue;
                }
                i += 1;
            }
            b'<' => {
                if let Some(gt_rel) = bytes[i + 1..].iter().position(|&b| b == b'>') {
                    let gt = i + 1 + gt_rel;
                    if gt + 1 < len && bytes[gt + 1] == b'{' {
                        let mut depth = 1usize;
                        let mut k = gt + 2;
                        while k < len && depth > 0 {
                            if bytes[k] == b'{' {
                                depth += 1;
                            } else if bytes[k] == b'}' {
                                depth -= 1;
                            }
                            k += 1;
                        }
                        if depth == 0 {
                            out.push_str(&input[seg_start..i]);
                            clean_stat_text_into(&input[gt + 2..k - 1], out);
                            i = k;
                            seg_start = i;
                            continue;
                        }
                    }
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    if seg_start < len {
        out.push_str(&input[seg_start..]);
    }
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

#[inline]
fn sha256_compress(h: &mut [u32; 8], chunk: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
        w[i] = u32::from_be_bytes(*word);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    h[0] = h[0].wrapping_add(a);
    h[1] = h[1].wrapping_add(b);
    h[2] = h[2].wrapping_add(c);
    h[3] = h[3].wrapping_add(d);
    h[4] = h[4].wrapping_add(e);
    h[5] = h[5].wrapping_add(f);
    h[6] = h[6].wrapping_add(g);
    h[7] = h[7].wrapping_add(hh);
}

/// Computes lowercase hexadecimal SHA-256 digest (FIPS 180-4) with zero external crates.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let (chunks, rem) = data.as_chunks::<64>();
    for chunk in chunks {
        sha256_compress(&mut h, chunk);
    }

    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let padded_len = if rem.len() < 56 { 64 } else { 128 };
    tail[padded_len - 8..padded_len].copy_from_slice(&bit_len.to_be_bytes());
    let (tail_chunks, _) = tail[..padded_len].as_chunks::<64>();
    for chunk in tail_chunks {
        sha256_compress(&mut h, chunk);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}
