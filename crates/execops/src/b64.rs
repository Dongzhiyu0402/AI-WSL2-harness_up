//! 最小 base64 编码（RFC 4648，带 padding）。
//!
//! 为什么要自己写 25 行而不引依赖：本项目的二进制要"单文件静态、无运行时依赖"（D02），
//! 而 base64 只在一个地方用（非 UTF-8 输出）。为 25 行代码引一个 crate，
//! 换来的只是多一个需要审计的供应链环节。
//!
//! **只做编码，不做解码**：解码在上层（适配器）做，后端不需要把 base64 解回字节
//! ——需要那样做的场景（`fs.write` 的 base64 入参）不在 T0 范围内，届时再补。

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
}
