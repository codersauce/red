//! Stand-in for builds without the `terminal` feature. It cannot be constructed.

use crossterm::event::{KeyEvent, KeyModifiers};

use super::{MouseInput, Pumped, SpawnOptions, TerminalColors, TerminalCursor, Transcript};
use crate::theme::Style;

#[derive(Debug)]
pub enum TerminalSession {}

impl TerminalSession {
    pub fn spawn(_: SpawnOptions) -> anyhow::Result<Self> {
        anyhow::bail!("This build of Red has no terminal. Rebuild with `--features terminal`")
    }
    pub fn pump(&mut self) -> Pumped {
        match *self {}
    }
    pub fn title(&self) -> &str {
        match *self {}
    }
    pub fn is_busy(&self) -> bool {
        match *self {}
    }
    pub fn resize(&mut self, _: u16, _: u16) {
        match *self {}
    }
    pub fn set_colors(&mut self, _: &TerminalColors) {
        match *self {}
    }
    pub fn send_key(&mut self, _: &KeyEvent) {
        match *self {}
    }
    pub fn paste(&mut self, _: &str) {
        match *self {}
    }
    pub fn mouse(&mut self, _: MouseInput, _: KeyModifiers, _: usize, _: usize) -> bool {
        match *self {}
    }
    pub fn wheel(&mut self, _: isize) {
        match *self {}
    }
    pub fn set_focused(&mut self, _: bool) {
        match *self {}
    }
    pub fn draw(&mut self, _: impl FnMut(usize, usize, &str, &Style)) -> Option<TerminalCursor> {
        match *self {}
    }
    pub fn transcript(&self) -> anyhow::Result<Transcript> {
        match *self {}
    }
}
