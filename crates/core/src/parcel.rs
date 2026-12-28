//! What is actually sent: a text, a file or a picture, with its name and, if
//! that makes it smaller, packed.
//!
//! ```text
//! | flags | [length] | name | type | preview | body ... |
//! ```
//!
//! Everything but the body comes first, so the other phone can show what is
//! coming as soon as the first packets are in.

use crate::pack::{pack, unpack};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    File,
    /// The body is in the format of [`crate::picture`].
    Picture,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parcel {
    pub kind: Kind,
    pub name: String,
    /// Media type, such as `application/pdf`.
    pub mime: String,
    /// A tiny [`crate::picture`] of what is inside.
    pub preview: Vec<u8>,
    pub body: Vec<u8>,
}

/// A parcel of which perhaps only the beginning has arrived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    /// `body` is as far as it got.
    pub parcel: Parcel,
    /// Length of the whole body.
    pub size: usize,
}

const PACKED: u8 = 4;
/// Larger bodies take phones too long to pack.
const MOST: usize = 3 << 20;
/// Nothing unpacks to more than this; a parcel that claims to is broken.
const LARGEST: usize = 64 << 20;

fn put_number(out: &mut Vec<u8>, mut n: usize) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

/// Reads from the front, or gives up if there is not enough.
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        (n <= self.0.len()).then(|| {
            let (head, rest) = self.0.split_at(n);
            self.0 = rest;
            head
        })
    }

    fn number(&mut self) -> Option<usize> {
        let mut n = 0usize;
        for shift in (0..32).step_by(7) {
            let b = self.take(1)?[0];
            n |= ((b & 127) as usize) << shift;
            if b < 128 {
                return Some(n);
            }
        }
        None
    }

    fn field(&mut self) -> Option<&'a [u8]> {
        let n = self.number()?;
        self.take(n)
    }
}

/// Whether packing this is worth the time, going by a piece from its middle.
fn squeezable(data: &[u8]) -> bool {
    const PIECE: usize = 24 << 10;
    if data.len() <= 2 * PIECE {
        return true;
    }
    let at = (data.len() - PIECE) / 2;
    data.len() <= MOST && pack(&data[at..at + PIECE]).len() < PIECE * 93 / 100
}

impl Parcel {
    pub fn text(text: &str) -> Self {
        Parcel { kind: Kind::Text, name: String::new(), mime: String::new(), preview: Vec::new(), body: text.into() }
    }

    pub fn seal(&self) -> Vec<u8> {
        let mut plain = Vec::with_capacity(self.body.len() + 64);
        if self.kind != Kind::Text {
            for field in [self.name.as_bytes(), self.mime.as_bytes(), &self.preview] {
                put_number(&mut plain, field.len());
                plain.extend(field);
            }
        }
        plain.extend(&self.body);
        let flags = self.kind as u8;
        if self.kind != Kind::Picture && squeezable(&plain) {
            let mut out = vec![flags | PACKED];
            put_number(&mut out, plain.len());
            out.extend(pack(&plain));
            if out.len() <= plain.len() {
                return out;
            }
        }
        plain.insert(0, flags);
        plain
    }

    /// Open a parcel of `total` bytes, or as much as can be told from its first
    /// few.
    pub fn open(data: &[u8], total: usize) -> Option<Opened> {
        let whole = data.len() >= total;
        let mut c = Cursor(data);
        let flags = c.take(1)?[0];
        let kind = [Kind::Text, Kind::File, Kind::Picture].get((flags & 3) as usize).copied()?;
        if flags >> 3 != 0 {
            return None;
        }
        let unpacked;
        let mut length = total - 1;
        if flags & PACKED != 0 {
            length = c.number().filter(|&n| n <= LARGEST)?;
            unpacked = unpack(c.0, length, whole);
            c = Cursor(&unpacked);
        }
        let before = c.0.len();
        let mut fields = [Vec::new(), Vec::new(), Vec::new()];
        if kind != Kind::Text {
            for f in &mut fields {
                *f = c.field()?.to_vec();
            }
        }
        let size = length.checked_sub(before - c.0.len())?;
        let [name, mime, preview] = fields;
        let clean = |f: Vec<u8>| String::from_utf8_lossy(&f).into_owned();
        Some(Opened {
            parcel: Parcel { kind, name: clean(name), mime: clean(mime), preview, body: c.0.to_vec() },
            size,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn file(body: Vec<u8>) -> Parcel {
        Parcel {
            kind: Kind::File,
            name: "Izvještaj.pdf".into(),
            mime: "application/pdf".into(),
            preview: vec![1, 2, 3],
            body,
        }
    }

    #[test]
    fn parcels_come_out_as_they_went_in() {
        let mut rng = Rng::new(2);
        let noise: Vec<u8> = (0..70_000).map(|_| rng.next_u32() as u8).collect();
        for p in [
            Parcel::text("Šta ima?"),
            Parcel::text(&"All work and no play makes Jack a dull boy. ".repeat(40)),
            file(b"id,name\n1,Ana\n".repeat(300)),
            file(noise.clone()),
            file(Vec::new()),
            Parcel { kind: Kind::Picture, name: "a.jpg".into(), mime: String::new(), preview: Vec::new(), body: noise },
        ] {
            let sealed = p.seal();
            assert!(sealed.len() < p.body.len() + 40);
            let opened = Parcel::open(&sealed, sealed.len()).unwrap();
            assert_eq!(opened.size, p.body.len());
            assert_eq!(opened.parcel, p);
        }
        assert!(Parcel::text("Vidimo se sutra kod kafane!").seal().len() < 20);
    }

    #[test]
    fn a_glimpse_shows_what_is_coming() {
        let mut rng = Rng::new(3);
        let list: String = (0..900).map(|i| format!("{i}, {}\n", rng.below(5000))).collect();
        for p in [file((0..9000).map(|_| rng.next_u32() as u8).collect()), file(list.into_bytes())] {
            let sealed = p.seal();
            let o = Parcel::open(&sealed[..100], sealed.len()).unwrap();
            assert_eq!((&o.parcel.name, &o.parcel.mime, o.size), (&p.name, &p.mime, p.body.len()));
            assert!(!o.parcel.body.is_empty() && p.body.starts_with(&o.parcel.body));
        }
        assert_eq!(Parcel::open(&[], 10), None);
        assert_eq!(Parcel::open(&[255, 3, 4], 10), None);
    }
}
