//! How the Xiph codecs' several header packets travel as one codec
//! configuration (Matroska's CodecPrivate for Vorbis and Theora): a
//! count, the sizes of all but the last in Xiph lacing, then the packets.

/// The header packets of a Xiph-laced configuration; `None` when the
/// lacing does not fit the bytes.
pub fn split_headers(private: &[u8]) -> Option<Vec<&[u8]>> {
    let (count_less_one, mut rest) = private.split_first()?;
    let count = usize::from(*count_less_one) + 1;
    let mut sizes = Vec::with_capacity(count);
    for _ in 1..count {
        let mut size = 0usize;
        loop {
            let (byte, after) = rest.split_first()?;
            rest = after;
            size += usize::from(*byte);
            if *byte != 255 {
                break;
            }
        }
        sizes.push(size);
    }
    let mut headers = Vec::with_capacity(count);
    for size in sizes {
        if size > rest.len() {
            return None;
        }
        let (header, after) = rest.split_at(size);
        headers.push(header);
        rest = after;
    }
    headers.push(rest);
    Some(headers)
}

/// The Xiph-laced configuration of `headers` (at most 255 of them).
pub fn join_headers(headers: &[&[u8]]) -> Vec<u8> {
    let mut private = Vec::new();
    let Some((last, firsts)) = headers.split_last() else {
        return private;
    };
    private.push(firsts.len().min(255) as u8);
    for header in firsts {
        let mut size = header.len();
        while size >= 255 {
            private.push(255);
            size -= 255;
        }
        private.push(size as u8);
    }
    for header in firsts {
        private.extend_from_slice(header);
    }
    private.extend_from_slice(last);
    private
}

/// The vendor string of a Vorbis comment header packet (`\x03vorbis`
/// then the comments), when the packet is one.
pub fn vorbis_vendor(comment_header: &[u8]) -> Option<&[u8]> {
    let body = comment_header.strip_prefix(b"\x03vorbis")?;
    let length = u32::from_le_bytes(body.get(..4)?.try_into().ok()?) as usize;
    body.get(4..)?.get(..length)
}

/// A Vorbis comment header packet holding `comments` (a Vorbis comment
/// block: vendor, count, fields).
pub fn vorbis_comment_header(comments: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(comments.len() + 8);
    packet.extend_from_slice(b"\x03vorbis");
    packet.extend_from_slice(comments);
    // The framing bit.
    packet.push(1);
    packet
}

/// A Vorbis comment block with a vendor and no fields.
pub fn empty_comments(vendor: &[u8]) -> Vec<u8> {
    let mut comments = Vec::with_capacity(vendor.len() + 8);
    comments.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    comments.extend_from_slice(vendor);
    comments.extend_from_slice(&0u32.to_le_bytes());
    comments
}

/// A Vorbis configuration with its comment header replaced by one that
/// holds `comments`; `None` when the configuration is not three laced
/// headers.
pub fn vorbis_with_comments(private: &[u8], comments: &[u8]) -> Option<Vec<u8>> {
    let headers = split_headers(private)?;
    let [identification, _, setup] = headers.as_slice() else {
        return None;
    };
    let comment_header = vorbis_comment_header(comments);
    Some(join_headers(&[identification, &comment_header, setup]))
}

/// A Vorbis configuration with the fields of its comment header taken
/// out and its vendor string kept.
pub fn vorbis_without_comments(private: &[u8]) -> Option<Vec<u8>> {
    let headers = split_headers(private)?;
    let vendor = headers.get(1).and_then(|header| vorbis_vendor(header));
    let comments = empty_comments(vendor.unwrap_or(b""));
    vorbis_with_comments(private, &comments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_lace_and_split() {
        let first = vec![1u8; 30];
        let second = vec![2u8; 600];
        let third = vec![3u8; 5];
        let private = join_headers(&[&first, &second, &third]);
        assert_eq!(&private[..5], &[2, 30, 255, 255, 90]);
        let headers = split_headers(&private).unwrap();
        assert_eq!(headers, [&first[..], &second[..], &third[..]]);
        assert!(split_headers(&private[..40]).is_none());
        assert!(split_headers(&[]).is_none());
    }

    #[test]
    fn comments_are_scrubbed_and_the_vendor_kept() {
        let mut comments = empty_comments(b"Xiph");
        comments[8..12].copy_from_slice(&1u32.to_le_bytes());
        comments.extend_from_slice(&7u32.to_le_bytes());
        comments.extend_from_slice(b"TITLE=x");
        let comment_header = vorbis_comment_header(&comments);
        let private = join_headers(&[b"\x01vorbis-id", &comment_header, b"\x05vorbis-setup"]);
        let scrubbed = vorbis_without_comments(&private).unwrap();
        let headers = split_headers(&scrubbed).unwrap();
        assert_eq!(vorbis_vendor(headers[1]), Some(&b"Xiph"[..]));
        assert_eq!(headers[1].len(), 7 + 4 + 4 + 4 + 1);
        assert_eq!(headers[2], b"\x05vorbis-setup");
    }
}
