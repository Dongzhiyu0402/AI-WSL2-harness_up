//! 最小 base64 编解码（RFC 4648，带 padding）。
//!
//! 为什么要自己写而不引依赖：本项目的二进制要"单文件静态、无运行时依赖"（D02），
//! 而 base64 只用在两处（非 UTF-8 输出编码、`fs.write` 的 base64 入参）。
//! 为几十行代码引一个 crate，换来的只是多一个需要审计的供应链环节。
//!
//! 解码**严格**：长度必须是 4 的倍数、padding 只许出现在末尾、不许夹空白或换行。
//! 宽松解码会让"我传的 base64 有错"变成"写进去的内容不对"，而后者更难查。

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 编码为 base64 字符串。
pub fn encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;

        out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        // 不足 3 字节时补 '='，补几个由 chunk 长度决定
        if chunk.len() > 1 {
            out.push(ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// 解码 base64。任一处不合法返回 `None`（不返回"尽量解出来的那部分"）。
pub fn decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }

    let mut out: Vec<u8> = Vec::with_capacity(bytes.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut pad: usize = 0;

    for (i, &b) in bytes.iter().enumerate() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                // padding 只允许出现在最后 4 字节组的末尾
                if i < bytes.len().saturating_sub(2) {
                    return None;
                }
                pad += 1;
                0
            }
            _ => return None, // 空白、换行、其它字符一律拒绝
        };
        if pad > 0 && b != b'=' {
            return None; // padding 之后还有数据
        }
        acc = (acc << 6) | u32::from(v);
        if (i + 1) % 4 == 0 {
            out.push((acc >> 16) as u8);
            if pad < 2 {
                out.push((acc >> 8) as u8);
            }
            if pad < 1 {
                out.push(acc as u8);
            }
            acc = 0;
        }
    }

    if pad > 2 {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors() {
        // RFC 4648 §10 的官方测试向量，一个都不许错
        assert_eq!(encode(b""), "");
        assert_eq!(encode(b"f"), "Zg==");
        assert_eq!(encode(b"fo"), "Zm8=");
        assert_eq!(encode(b"foo"), "Zm9v");
        assert_eq!(encode(b"foob"), "Zm9vYg==");
        assert_eq!(encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn binary_bytes_round_trip_shape() {
        assert_eq!(encode(&[0x00]), "AA==");
        assert_eq!(encode(&[0xff]), "/w==");
        assert_eq!(encode(&[0x00, 0xff]), "AP8=");
        assert_eq!(encode(&[0x00, 0xff, 0x00]), "AP8A");
    }

    #[test]
    fn length_is_always_multiple_of_four() {
        for n in 0..64usize {
            let data = vec![0x41u8; n];
            assert_eq!(encode(&data).len() % 4, 0, "n={n}");
        }
    }

    #[test]
    fn no_padding_when_input_is_exact_multiple_of_three() {
        let out = encode(b"abcabc");
        assert!(!out.contains('='), "6 字节正好整除，不该有 padding");
        assert_eq!(out.len(), 8);
    }

    #[test]
    fn decode_round_trips_every_rfc4648_vector() {
        for s in ["", "f", "fo", "foo", "foob", "fooba", "foobar"] {
            let encoded = encode(s.as_bytes());
            assert_eq!(decode(&encoded).as_deref(), Some(s.as_bytes()), "{s}");
        }
    }

    #[test]
    fn decode_rejects_malformed_input() {
        // 长度不是 4 的倍数
        assert!(decode("Zg=").is_none());
        assert!(decode("Zm9vY").is_none());
        // padding 之后还有内容
        assert!(decode("Zg==Zg==").is_none());
        // 非法字符
        assert!(decode("Zm9v\n").is_none(), "换行必须拒绝，不许静默忽略");
        assert!(decode("Zm-v").is_none());
        // padding 出现在中间
        assert!(decode("Zg==Zm9v").is_none());
    }

    #[test]
    fn decode_handles_full_binary_range() {
        let data: Vec<u8> = (0u8..=255).collect();
        assert_eq!(decode(&encode(&data)).as_deref(), Some(data.as_slice()));
    }
}
