//! LZ4 frame decompression for the `lzfs://` storage media
//! (`plugins/lzfs.cpp`). Block format decoder is a safe port of the
//! reference's `DecompressBlock`.

const MIN_MATCH: usize = 4;
const LAST_LITERALS: usize = 5;
const MF_LIMIT: usize = 12;
const MATCH_LENGTH_BITS: u32 = 4;
const RUN_MASK: u32 = 0xF;

pub fn is_lz4_frame(data: &[u8]) -> bool {
    data.len() >= 4 && data[0] == 0x04 && data[1] == 0x22 && data[2] == 0x4D && data[3] == 0x18
}

fn decompress_block(block: &[u8], output: &mut [u8]) -> Result<usize, String> {
    const ERR: &str = "Invalid LZ4 compressed stream.";
    let iend = block.len();
    let oend = output.len();
    let mut src = 0usize;
    let mut dst = 0usize;
    loop {
        if src >= iend {
            return Err(ERR.into());
        }
        let token = block[src];
        src += 1;
        let mut length = (token >> MATCH_LENGTH_BITS) as usize;
        if length == RUN_MASK as usize {
            loop {
                if src >= iend {
                    return Err(ERR.into());
                }
                let n = block[src] as usize;
                src += 1;
                length = length.checked_add(n).ok_or(ERR)?;
                if n != 255 {
                    break;
                }
            }
        }
        let copy_end = dst.checked_add(length).ok_or(ERR)?;
        let near_end = oend.saturating_sub(MF_LIMIT);
        let src_near_end = iend.saturating_sub(3 + LAST_LITERALS);
        if copy_end > near_end || src.saturating_add(length) > src_near_end {
            if src + length != iend || copy_end > oend {
                return Err(ERR.into());
            }
            output[dst..copy_end].copy_from_slice(&block[src..src + length]);
            dst = copy_end;
            break;
        }
        if src + length > iend {
            return Err(ERR.into());
        }
        output[dst..copy_end].copy_from_slice(&block[src..src + length]);
        src += length;
        dst = copy_end;
        if src + 2 > iend {
            return Err(ERR.into());
        }
        let rec_offset = u16::from_le_bytes([block[src], block[src + 1]]) as usize;
        src += 2;
        if rec_offset == 0 || rec_offset > dst {
            return Err(ERR.into());
        }
        let match_pos = dst - rec_offset;
        length = (token & 0x0F) as usize;
        if length == 15 {
            loop {
                if src >= iend {
                    return Err(ERR.into());
                }
                let n = block[src] as usize;
                src += 1;
                length = length.checked_add(n).ok_or(ERR)?;
                if src > iend.saturating_sub(LAST_LITERALS) {
                    return Err(ERR.into());
                }
                if n != 255 {
                    break;
                }
            }
        }
        length += MIN_MATCH;
        if dst + length > oend {
            return Err(ERR.into());
        }
        for i in 0..length {
            let b = output[match_pos + i];
            output[dst + i] = b;
        }
        dst += length;
    }
    Ok(dst)
}

pub fn decompress_lz4_frame(data: &[u8]) -> Result<Vec<u8>, String> {
    const ERR: &str = "Invalid LZ4 compressed stream.";
    if !is_lz4_frame(data) {
        return Err(ERR.into());
    }
    let mut pos = 4usize;
    let flags = *data.get(pos).ok_or(ERR)?;
    pos += 1;
    if (flags >> 6) != 1 {
        return Err(ERR.into());
    }
    let has_block_checksum = flags & 0x10 != 0;
    let has_content_length = flags & 0x08 != 0;
    let has_content_checksum = flags & 0x04 != 0;
    let has_dictionary = flags & 0x01 != 0;
    let code = *data.get(pos).ok_or(ERR)?;
    pos += 1;
    let block_size: usize = match (code >> 4) & 7 {
        4 => 0x10000,
        5 => 0x40000,
        6 => 0x100000,
        7 => 0x400000,
        _ => return Err(ERR.into()),
    };
    let mut original_length = 0usize;
    if has_content_length {
        if pos + 8 > data.len() {
            return Err(ERR.into());
        }
        let len = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
        original_length = len.min(1 << 31) as usize;
        pos += 8;
    }
    if has_dictionary {
        if pos + 4 > data.len() {
            return Err(ERR.into());
        }
        pos += 4;
    }
    if pos + 1 > data.len() {
        return Err(ERR.into());
    }
    pos += 1; // descriptor checksum
    let mut out = Vec::with_capacity(original_length);
    let mut block_buf = vec![0u8; block_size];
    loop {
        if pos + 4 > data.len() {
            return Err(ERR.into());
        }
        let block = i32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
        pos += 4;
        if block == 0 {
            if has_content_checksum {
                if pos + 4 > data.len() {
                    return Err(ERR.into());
                }
                pos += 4;
            }
            break;
        }
        if block < 0 {
            let n = (block & 0x7fff_ffff) as usize;
            if pos + n > data.len() {
                return Err(ERR.into());
            }
            out.extend_from_slice(&data[pos..pos + n]);
            pos += n;
            if has_block_checksum {
                if pos + 4 > data.len() {
                    return Err(ERR.into());
                }
                pos += 4;
            }
        } else {
            let n = block as usize;
            if n > block_size || pos + n > data.len() {
                return Err(ERR.into());
            }
            let written = decompress_block(&data[pos..pos + n], &mut block_buf)?;
            pos += n;
            out.extend_from_slice(&block_buf[..written]);
            if has_block_checksum {
                if pos + 4 > data.len() {
                    return Err(ERR.into());
                }
                pos += 4;
            }
        }
    }
    Ok(out)
}
