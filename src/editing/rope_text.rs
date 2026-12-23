//! Lets Vimlet read a buffer's rope.
//!
//! Vimlet has this adapter too, but its `ropey` feature also turns on line
//! endings that neither Vimlet nor Neovim has, such as a form feed. Lines would
//! then have different numbers in Red and in Vimlet.

use ropey::Rope;

pub(crate) struct RopeText(pub(crate) Rope);

impl std::ops::Deref for RopeText {
    type Target = Rope;

    fn deref(&self) -> &Rope {
        &self.0
    }
}

impl vimlet::TextSource for RopeText {
    fn len_bytes(&self) -> usize {
        self.0.len_bytes()
    }

    fn chunk_at(&self, byte: usize) -> (&str, usize) {
        let (chunk, start, _, _) = self.0.chunk_at_byte(byte);
        (chunk, start)
    }

    fn scalar_to_byte(&self, scalar: usize) -> usize {
        self.0.char_to_byte(scalar.min(self.0.len_chars()))
    }

    fn byte_to_scalar(&self, byte: usize) -> usize {
        self.0.byte_to_char(byte)
    }
}
