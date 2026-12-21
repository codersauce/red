//! Reusable selectable list primitive for compact modal components.
//!
//! [`List`] owns row selection and viewport scrolling while callers own item meaning and
//! resulting editor actions. Row widths are clipped in terminal columns.

use crate::{
    theme::Style,
    ui::RenderBuffer,
    unicode_utils::{fit_display_width, truncate_display_width_with_marker, TruncationSide},
};

use super::{Component, SelectionViewport};

pub struct List {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    items: Vec<String>,
    display_items: Vec<String>,
    item_style: Style,
    selected_item_style: Style,
    viewport: SelectionViewport,
}

impl List {
    pub fn new(
        x: usize,
        y: usize,
        width: usize,
        height: usize,
        items: Vec<String>,
        item_style: &Style,
        selected_item_style: &Style,
    ) -> Self {
        let display_items = items.iter().map(|s| truncate(s, width)).collect();
        let item_count = items.len();
        List {
            x,
            y,
            width,
            height,
            items,
            display_items,
            item_style: item_style.clone(),
            selected_item_style: selected_item_style.clone(),
            viewport: SelectionViewport::new(item_count, height),
        }
    }

    pub fn move_down(&mut self) {
        self.viewport.move_by(1);
    }

    pub(crate) fn move_up(&mut self) {
        self.viewport.move_by(-1);
    }

    pub fn page_down(&mut self) {
        self.move_by(self.height as isize);
    }

    pub fn page_up(&mut self) {
        self.move_by(-(self.height as isize));
    }

    pub(crate) fn len(&self) -> usize {
        self.viewport.len()
    }

    pub(crate) fn move_by(&mut self, delta: isize) {
        if self.viewport.len() == 0 || self.height == 0 {
            return;
        }
        self.viewport.move_by(delta);
    }

    pub fn selected_item(&self) -> String {
        self.items
            .get(self.viewport.selected())
            .cloned()
            .unwrap_or_default()
    }

    pub fn selected_index(&self) -> Option<usize> {
        (self.viewport.len() > 0).then_some(self.viewport.selected())
    }

    pub fn set_items(&mut self, new_items: Vec<String>) {
        self.display_items = new_items
            .iter()
            .map(|item| truncate(item, self.width))
            .collect();
        self.items = new_items;
        self.viewport.reset(self.items.len());
    }

    pub(crate) fn set_item_count(&mut self, count: usize) {
        self.items.clear();
        self.display_items.clear();
        self.viewport.reset(count);
    }

    pub(crate) fn set_bounds(&mut self, x: usize, y: usize, width: usize, height: usize) {
        self.x = x;
        self.y = y;
        self.width = width;
        self.height = height;
        self.display_items = self
            .items
            .iter()
            .map(|item| truncate(item, self.width))
            .collect();
        self.viewport.set_height(height);
    }

    pub(crate) fn set_styles(&mut self, item_style: &Style, selected_item_style: &Style) {
        self.item_style = item_style.clone();
        self.selected_item_style = selected_item_style.clone();
    }

    pub fn set_selected_item(&mut self, item: &str) {
        let Some(index) = self.items.iter().position(|candidate| candidate == item) else {
            return;
        };
        self.viewport.select(index);
    }

    pub fn set_selected_index(&mut self, index: usize) {
        self.viewport.select(index);
    }

    pub fn items(&self) -> &Vec<String> {
        &self.items
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.viewport.len() == 0
    }

    pub(crate) fn top_index(&self) -> usize {
        self.viewport.top()
    }
}

impl Component for List {
    fn draw(&self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        for (i, y) in (self.y..self.y + self.height).enumerate() {
            if let Some(item) = self.display_items.get(y - self.y + self.viewport.top()) {
                let style = if self.viewport.selected() == self.viewport.top() + i {
                    &self.selected_item_style
                } else {
                    &self.item_style
                };
                let line = fit_display_width(&format!(" {item}"), self.width);
                buffer.set_text(self.x, y, &line, style);
            }
        }

        Ok(())
    }

    fn handle_event(&mut self, ev: &crossterm::event::Event) -> Option<crate::action::KeyAction> {
        match ev {
            crossterm::event::Event::Key(event) => match event.code {
                crossterm::event::KeyCode::Esc => Some(crate::action::KeyAction::Single(
                    crate::action::Action::CloseDialog,
                )),
                _ => None,
            },
            crossterm::event::Event::Mouse(ev) => {
                let crossterm::event::MouseEvent { kind, .. } = ev;
                match kind {
                    crossterm::event::MouseEventKind::Down(_) => Some(
                        crate::action::KeyAction::Single(crate::action::Action::CloseDialog),
                    ),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn cursor_position(&self) -> Option<(usize, usize)> {
        None
    }
}

fn truncate(s: &str, max_width: usize) -> String {
    truncate_display_width_with_marker(
        s.trim_start_matches('/'),
        max_width,
        "…",
        TruncationSide::Right,
    )
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::unicode_utils::display_width;

    #[test]
    fn test_truncate() {
        assert_eq!(truncate("hello world", 5), "hell…");
    }

    #[test]
    fn test_truncate_uses_display_width() {
        assert_eq!(truncate("ab👋cd", 5), "ab👋…");
        assert_eq!(display_width(&truncate("ab👋cd", 5)), 5);
    }

    #[test]
    fn test_empty_list_navigation_is_safe() {
        let style = Style::default();
        let mut list = List::new(0, 0, 10, 3, vec![], &style, &style);

        list.move_down();
        list.move_up();

        assert_eq!(list.selected_item(), "");
    }

    #[test]
    fn test_set_items_preserves_full_selected_value() {
        let style = Style::default();
        let mut list = List::new(0, 0, 5, 3, vec![], &style, &style);

        list.set_items(vec!["ab👋cd".to_string()]);

        assert_eq!(list.selected_item(), "ab👋cd");
        assert_eq!(display_width(&list.display_items[0]), 5);
    }

    #[test]
    fn dynamic_item_count_supports_navigation_without_materializing_labels() {
        let style = Style::default();
        let mut list = List::new(0, 0, 10, 2, vec![], &style, &style);

        list.set_item_count(3);
        list.move_down();
        list.move_down();

        assert!(list.items.is_empty());
        assert!(list.display_items.is_empty());
        assert_eq!(list.selected_index(), Some(2));
        assert_eq!(list.top_index(), 1);
    }
}
