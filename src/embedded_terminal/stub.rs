//! Stand-in for builds without the `terminal` feature. It cannot be constructed.

use crossterm::event::{KeyEvent, KeyModifiers};

use super::{
    ExitStatus, MouseInput, Pumped, RemoteProcess, ScreenOptions, ScreenPosition, SpawnOptions,
    TerminalColors, TerminalCursor, Transcript,
};
use crate::theme::Style;

pub fn end_programs() {}

#[derive(Debug)]
pub enum TerminalSession {}

impl TerminalSession {
    pub fn spawn(_: SpawnOptions) -> anyhow::Result<Self> {
        anyhow::bail!("This build of Red has no terminal. Rebuild with `--features terminal`")
    }
    pub fn screen(_: &ScreenOptions) -> anyhow::Result<Self> {
        anyhow::bail!("This build of Red has no terminal")
    }
    pub fn run(&mut self, _: &SpawnOptions) -> anyhow::Result<()> {
        match *self {}
    }
    pub fn begin(&mut self) -> anyhow::Result<()> {
        match *self {}
    }
    pub fn close_chapter(&mut self, _: &str) -> anyhow::Result<()> {
        match *self {}
    }
    pub fn output(&self) -> anyhow::Result<String> {
        match *self {}
    }
    pub fn size(&self) -> (u16, u16) {
        match *self {}
    }
    pub fn feed(&mut self, _: &str) {
        match *self {}
    }
    pub fn finish(&mut self, _: ExitStatus) {
        match *self {}
    }
    pub fn attach(&mut self, _: RemoteProcess) {
        match *self {}
    }
    pub fn stop(&mut self) {
        match *self {}
    }
    pub fn take_control(&mut self) -> anyhow::Result<()> {
        match *self {}
    }
    pub fn return_control(&mut self) {
        match *self {}
    }
    pub fn set_read_only(&mut self, _: bool) {
        match *self {}
    }
    pub fn has_marks(&self) -> bool {
        match *self {}
    }
    pub fn was_typed_in(&self) -> bool {
        match *self {}
    }
    pub fn enter_command(&mut self, _: &str) {
        match *self {}
    }
    pub fn submit_command(&mut self) -> anyhow::Result<()> {
        match *self {}
    }
    pub fn interrupt(&mut self) {
        match *self {}
    }
    pub fn commands_done(&self) -> (u64, Option<u32>) {
        match *self {}
    }
    pub fn last_done(&self) -> Option<std::time::Instant> {
        match *self {}
    }
    pub fn text_since(&self, _: (usize, usize)) -> anyhow::Result<String> {
        match *self {}
    }
    pub fn directory(&self) -> Option<std::path::PathBuf> {
        match *self {}
    }
    pub fn shell_name(&self) -> Option<String> {
        match *self {}
    }
    pub fn is_read_only(&self) -> bool {
        match *self {}
    }
    pub fn prompt(&self) -> Option<String> {
        match *self {}
    }
    pub fn progress(&self) -> Option<u8> {
        match *self {}
    }
    pub fn position(&self) -> ScreenPosition {
        match *self {}
    }
    pub fn scroll_to_row(&mut self, _: usize) {
        match *self {}
    }
    pub fn rows_where(&self, _: impl Fn(&str) -> bool) -> anyhow::Result<Vec<usize>> {
        match *self {}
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
    pub fn is_in_command(&self) -> bool {
        match *self {}
    }
    pub fn edits_line(&self) -> bool {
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
    pub fn brackets_pastes(&self) -> bool {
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
