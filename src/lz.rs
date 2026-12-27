//! Namco's LZ: a flag byte (low bit first, its top set bit is a stop mark), 1 = literal, 0 = `LLLLLddd dddddddd`
//! (length 0 means 32, distance 0 means 2048). A flag byte of 0 ends the stream.
use anyhow::{Context, Result, bail};

pub fn unpack(src: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(src.len() * 3);
    let mut i = 0;
    let mut next = || {
        let b = src.get(i).copied().context("LZ data ends early");
        i += 1;
        b
    };
    loop {
        let mut flags = next()?;
        if flags == 0 {
            return Ok(out);
        }
        while flags > 1 {
            if flags & 1 == 1 {
                out.push(next()?);
            } else {
                let (a, b) = (next()? as usize, next()? as usize);
                let len = if a >> 3 == 0 { 32 } else { a >> 3 };
                let dist = match (a & 7) << 8 | b {
                    0 => 2048,
                    d => d,
                };
                if dist > out.len() {
                    bail!("LZ distance {dist} is before the start of the output ({})", out.len());
                }
                for _ in 0..len {
                    out.push(out[out.len() - dist]);
                }
            }
            flags >>= 1;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    #[test]
    fn literals_runs_and_end() {
        // literal 'a', copy 3 from distance 1, literal 'b', stop mark, end
        assert_eq!(super::unpack(&[0b1101, b'a', 3 << 3, 1, b'b', 0]).unwrap(), b"aaaab");
        // length 0 is 32
        assert_eq!(super::unpack(&[0b101, b'x', 0, 1, 0]).unwrap(), vec![b'x'; 33]);
        assert!(super::unpack(&[0b10, 3 << 3, 1, 0]).is_err());
        assert!(super::unpack(&[0b11]).is_err());
    }
}
