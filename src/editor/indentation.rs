use crate::{
    config::{Config, IndentationConfig},
    tab_stops::TabStops,
};
use std::collections::HashMap;

/// Resolved settings from language definitions and built-in widths, each with
/// the global indentation options applied.
pub(super) struct IndentationRules {
    configured: HashMap<String, Indentation>,
    builtin: HashMap<String, Indentation>,
    pub fallback: Indentation,
}

impl IndentationRules {
    pub fn new(config: &Config) -> Self {
        let widths = HashMap::from([
            ("rs", 4),
            ("rust", 4),
            ("js", 2),
            ("javascript", 2),
            ("jsx", 2),
            ("mjs", 2),
            ("cjs", 2),
            ("ts", 2),
            ("typescript", 2),
            ("tsx", 2),
            ("json", 2),
            ("jsonc", 2),
            ("toml", 2),
            ("yaml", 2),
            ("yml", 2),
            ("sh", 2),
            ("bash", 2),
            ("zsh", 2),
            ("fish", 4),
            ("python", 4),
            ("blood", 4),
            ("kujo", 4),
        ]);
        let mut configured = HashMap::new();
        let mut languages = config.languages.iter().collect::<Vec<_>>();
        languages.sort_unstable_by_key(|(id, _)| *id);
        for (language, definition) in languages {
            if definition.indent_width.is_none() && definition.indentation == Default::default() {
                continue;
            }
            let options = config.indentation.overlay(&definition.indentation);
            let baseline = definition
                .indent_width
                .or_else(|| widths.get(language.as_str()).copied())
                .or_else(|| {
                    definition.extensions.iter().find_map(|ext| {
                        widths
                            .get(ext.trim_start_matches('.').to_ascii_lowercase().as_str())
                            .copied()
                    })
                })
                .unwrap_or(4);
            let settings = Indentation::resolve(baseline, &options);
            for extension in &definition.extensions {
                configured
                    .entry(extension.trim_start_matches('.').to_ascii_lowercase())
                    .or_insert_with(|| settings.clone());
            }
            configured.insert(language.clone(), settings);
        }
        let builtin = widths
            .into_iter()
            .map(|(name, width)| {
                (
                    name.to_owned(),
                    Indentation::resolve(width, &config.indentation),
                )
            })
            .collect();
        Self {
            configured,
            builtin,
            fallback: Indentation::resolve(4, &config.indentation),
        }
    }

    /// Settings a language definition configures, without built-in or fallback widths.
    #[cfg(feature = "helix")]
    pub fn configured(
        &self,
        language: Option<&str>,
        extension: Option<&str>,
    ) -> Option<&Indentation> {
        language
            .and_then(|key| self.configured.get(key))
            .or_else(|| extension.and_then(|key| self.configured.get(key)))
    }

    pub fn get(&self, language: Option<&str>, extension: Option<&str>) -> &Indentation {
        for rules in [&self.configured, &self.builtin] {
            if let Some(settings) = language
                .and_then(|key| rules.get(key))
                .or_else(|| extension.and_then(|key| rules.get(key)))
            {
                return settings;
            }
        }
        &self.fallback
    }
}

#[derive(Debug, Clone)]
pub(super) struct Indentation {
    pub shift_width: usize,
    pub tab_width: usize,
    pub tab_stops: TabStops,
    pub expand_tab: bool,
    soft_stops: Option<TabStops>,
    pub shift_stops: TabStops,
    soft_stops_configured: bool,
    smart_tab: bool,
    round_shifts: bool,
    copy_indent: bool,
    preserve_indent: bool,
}

impl Indentation {
    pub fn resolve(baseline: usize, config: &IndentationConfig) -> Self {
        let tab_width = config.tabstop.unwrap_or(baseline);
        let tab_stops = TabStops::new(tab_width, config.vartabstop.as_deref().unwrap_or_default());
        let shift_stops = match config.shiftwidth {
            Some(0) => tab_stops.clone(),
            width => width.unwrap_or(baseline).into(),
        };
        // Consumers with a single width, including Insert-mode soft tabs and
        // LSP formatters, use the width at the start of the line.
        let shift_width = shift_stops.interval_width(0);
        let soft_width = match config.softtabstop {
            Some(width) if width < 0 => shift_width,
            Some(width) => width as usize,
            None => baseline,
        };
        let variable_soft = config.varsofttabstop.as_deref().unwrap_or_default();
        let soft_stops = (soft_width != 0 || !variable_soft.is_empty())
            .then(|| TabStops::new(soft_width, variable_soft));

        Self {
            shift_width,
            tab_width: tab_stops.interval_width(0),
            tab_stops,
            expand_tab: config.expandtab.unwrap_or(true),
            soft_stops,
            shift_stops,
            soft_stops_configured: config.softtabstop.is_some() || !variable_soft.is_empty(),
            smart_tab: config.smarttab.unwrap_or(false),
            round_shifts: config.shiftround.unwrap_or(false),
            copy_indent: config.copyindent.unwrap_or(false),
            preserve_indent: config.preserveindent.unwrap_or(false),
        }
    }

    pub fn shift(&self, mut column: usize, count: u16, right: bool) -> usize {
        let mut levels = count.max(1) as isize;
        if self.round_shifts {
            let base = self.shift_stops.at_or_before(column);
            // For a left shift, aligning an in-between column completes the first level.
            if !right && column > base {
                levels -= 1;
            }
            column = base;
        }
        self.shift_stops
            .shift_indent(column, if right { levels } else { -levels })
    }

    pub fn editing_stops(&self, leading: bool) -> Option<TabStops> {
        if self.smart_tab && leading {
            Some(self.shift_width.into())
        } else {
            self.soft_stops.clone()
        }
    }

    pub fn backspace_stops(&self, leading: bool) -> Option<TabStops> {
        if leading || self.soft_stops_configured {
            self.editing_stops(leading)
        } else {
            None
        }
    }

    pub fn whitespace(&self, mut start: usize, end: usize) -> String {
        if self.expand_tab {
            return " ".repeat(end.saturating_sub(start));
        }
        let mut text = String::new();
        while start < end {
            let next = self.tab_stops.next(start);
            if next > end {
                break;
            }
            text.push('\t');
            start = next;
        }
        text.extend(std::iter::repeat_n(' ', end.saturating_sub(start)));
        text
    }

    pub fn whitespace_for_columns(&self, columns: usize) -> String {
        self.whitespace(0, columns)
    }

    pub fn autoindent(&self, source: &str) -> String {
        if self.copy_indent {
            source.to_owned()
        } else {
            self.whitespace_for_columns(crate::unicode_utils::display_width_with_tabs(
                source,
                &self.tab_stops,
            ))
        }
    }

    pub fn update_indent(&self, existing: &str, target: usize, autoindent: bool) -> String {
        if !(self.preserve_indent || autoindent && self.copy_indent) {
            return self.whitespace_for_columns(target);
        }
        let mut column = 0;
        let mut end = 0;
        for (index, grapheme) in
            unicode_segmentation::UnicodeSegmentation::grapheme_indices(existing, true)
        {
            let next = if grapheme == "\t" {
                self.tab_stops.next(column)
            } else {
                column + crate::unicode_utils::display_width(grapheme)
            };
            if next > target {
                break;
            }
            column = next;
            end = index + grapheme.len();
        }
        let mut text = existing[..end].to_owned();
        text.push_str(&self.whitespace(column, target));
        text
    }
}
