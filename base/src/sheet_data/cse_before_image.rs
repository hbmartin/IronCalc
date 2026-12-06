use std::{collections::HashMap, sync::Arc};

use crate::types::{Cell, FormulaValue, Styles};

pub(crate) type CseBeforeImages = HashMap<(i32, i32), Arc<CseBeforeImage>>;

/// The authored cells and formatting displaced by one live CSE write.
#[derive(Clone, Debug)]
pub(crate) struct CseBeforeImage {
    pub extent: (i32, i32),
    pub cells: HashMap<(i32, i32), SavedCseCell>,
    pub styles: HashMap<(i32, i32), CseStyleChange>,
}

/// A formula hidden by a CSE has no slot in the live formula table.
#[derive(Clone, Debug)]
pub(crate) enum SavedCseCell {
    Value(Cell),
    Formula {
        text: String,
        dynamic: bool,
        value: FormulaValue,
    },
}

/// The only style fields that writing an array formula can change.
#[derive(Clone, Debug, Default)]
pub(crate) struct CseStyleChange {
    quote_prefix: Option<(bool, bool)>,
    num_fmt: Option<(String, String)>,
}

impl CseBeforeImage {
    pub(crate) fn record_style(
        &mut self,
        position: (i32, i32),
        original: i32,
        written: i32,
        styles: &Styles,
    ) -> Result<(), String> {
        if original == written && !self.styles.contains_key(&position) {
            return Ok(());
        }
        let original = styles.get_style(original)?;
        let written = styles.get_style(written)?;
        let previous = self.styles.remove(&position).unwrap_or_default();
        let change = CseStyleChange {
            quote_prefix: style_change(
                previous.quote_prefix,
                original.quote_prefix,
                written.quote_prefix,
            ),
            num_fmt: style_change(previous.num_fmt, original.num_fmt, written.num_fmt),
        };
        if change.quote_prefix.is_some() || change.num_fmt.is_some() {
            self.styles.insert(position, change);
        }
        Ok(())
    }
}

/// During replacement, carry forward the original value only while the old
/// array's write still accounts for this field's value.
fn style_change<T: PartialEq>(previous: Option<(T, T)>, original: T, written: T) -> Option<(T, T)> {
    let original = match previous {
        Some((before, after)) if after == original => before,
        _ => original,
    };
    (original != written).then_some((original, written))
}

impl CseStyleChange {
    pub(crate) fn restore(&self, index: i32, styles: &mut Styles) -> Result<i32, String> {
        let mut style = styles.get_style(index)?;
        let mut changed = false;
        if let Some((before, after)) = self.quote_prefix {
            if style.quote_prefix == after {
                style.quote_prefix = before;
                changed = true;
            }
        }
        if let Some((before, after)) = &self.num_fmt {
            if &style.num_fmt == after {
                style.num_fmt.clone_from(before);
                changed = true;
            }
        }
        Ok(if changed {
            styles.get_style_index_or_create(&style)
        } else {
            index
        })
    }
}

pub(crate) fn rewrite_saved_formulas(
    images: &mut Option<Arc<CseBeforeImages>>,
    mut rewrite: impl FnMut(&str) -> String,
) {
    let Some(images) = images else {
        return;
    };
    for image in Arc::make_mut(images).values_mut() {
        if image
            .cells
            .values()
            .any(|cell| matches!(cell, SavedCseCell::Formula { .. }))
        {
            for cell in Arc::make_mut(image).cells.values_mut() {
                if let SavedCseCell::Formula { text, .. } = cell {
                    *text = rewrite(text);
                }
            }
        }
    }
}
