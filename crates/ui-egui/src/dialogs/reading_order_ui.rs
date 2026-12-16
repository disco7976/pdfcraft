//! Accessibility ▸ Fix reading order: the tagged blocks of the current page in the order a screen
//! reader reads them, numbered, each with the start of its text; a block moves earlier or later
//! among the tags beside it in the structure tree.

use std::sync::Arc;

use craft::behavior::{DisplayOrder, ItemSource, Selection, SelectionChange};
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::list::{List, ListRow};
use craft::ui::patterns::form_dialogs::{FormButtons, FormDialog};
use egui::Ui;
use pdfcraft_cos::ObjRef;
use pdfcraft_engine::a11y::{TagInfo, TagPlacement};
use pdfcraft_engine::{DocId, Edit};

use crate::PdfCraftApp;

/// The characters of a block's text shown beside it.
const EXCERPT: usize = 60;

#[derive(Clone, Debug, Default, PartialEq)]
struct NoFields;

/// One block of the page, as listed.
#[derive(Clone, Debug)]
struct Block {
    tag: TagInfo,
    text: String,
}

pub(crate) struct ReadingOrderDialog {
    id: DialogId,
    doc: DocId,
    page: usize,
    /// The page's blocks, read for this edit generation.
    blocks: Arc<Vec<Block>>,
    generation: u64,
    selected: Option<ObjRef>,
    /// What was asked: move the selected block earlier (`true`) or later.
    move_earlier: Option<bool>,
    /// Every tag of the document, to find a block's neighbours under the same parent.
    tags: Arc<Vec<TagInfo>>,
}

struct Rows(usize);

impl DisplayOrder<usize> for Rows {
    fn len(&self) -> usize {
        self.0
    }
    fn key(&self, at: usize) -> usize {
        at
    }
}

impl ItemSource<usize> for Rows {}

/// The tags drawn on `page` with no ancestor drawn there: the page's blocks, in reading order.
fn page_blocks(doc: &pdfcraft_engine::Document, tags: &[TagInfo], page: usize) -> Vec<Block> {
    let on_page: std::collections::HashSet<ObjRef> = tags.iter().filter(|t| t.page == Some(page)).map(|t| t.object).collect();
    let parent_of: std::collections::HashMap<ObjRef, Option<ObjRef>> = tags.iter().map(|t| (t.object, t.parent)).collect();
    let nested = |t: &TagInfo| {
        let mut up = t.parent;
        let mut steps = 0;
        while let Some(p) = up {
            if on_page.contains(&p) {
                return true;
            }
            up = parent_of.get(&p).copied().flatten();
            steps += 1;
            if steps > 256 {
                break;
            }
        }
        false
    };
    tags.iter()
        .filter(|t| t.page == Some(page) && !nested(t))
        .map(|t| {
            let text: String = doc.tag_content(t.object).unwrap_or_default().iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join(" ");
            let text = t.alt.clone().filter(|_| text.trim().is_empty()).unwrap_or(text);
            Block { tag: t.clone(), text: text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(EXCERPT).collect() }
        })
        .collect()
}

impl PdfCraftApp {
    pub(crate) fn open_reading_order(&mut self) {
        let Some((i, id)) = self.active_ids() else { return };
        let page = self.views[i].current();
        let Some(doc) = self.session.get(id) else { return };
        let tags = Arc::new(doc.tags());
        if tags.is_empty() {
            self.notify_tr("This document has no tags, so it has no reading order to fix. Use Automatically tag PDF first.");
            return;
        }
        let blocks = Arc::new(page_blocks(doc, &tags, page));
        let dialog = ReadingOrderDialog {
            id: dialog_id("a11y.reading_order"),
            doc: id,
            page,
            blocks,
            generation: doc.edit_generation(),
            selected: None,
            move_earlier: None,
            tags,
        };
        crate::dialogs::host::open(self, dialog);
    }

    pub(crate) fn reading_order_pass(&mut self, ctx: &egui::Context) {
        let current_page = self.active_ids().and_then(|(i, _)| self.views.get(i)).map(|v| v.current());
        let Some(d) = self.dialogs.get_mut::<ReadingOrderDialog>() else { return };
        if let Some(earlier) = d.move_earlier.take()
            && let Some(selected) = d.selected
            && let Some(tag) = d.tags.iter().find(|t| t.object == selected)
        {
            let siblings: Vec<&TagInfo> = d.tags.iter().filter(|t| t.parent == tag.parent && t.depth == tag.depth).collect();
            let at = siblings.iter().position(|t| t.object == selected);
            let edit = at.and_then(|at| {
                if earlier {
                    at.checked_sub(1).and_then(|b| siblings.get(b)).map(|anchor| Edit::MoveTag {
                        object: selected,
                        anchor: anchor.object,
                        placement: TagPlacement::Before,
                    })
                } else {
                    siblings.get(at + 1).map(|anchor| Edit::MoveTag { object: selected, anchor: anchor.object, placement: TagPlacement::After })
                }
            });
            if let Some(edit) = edit {
                self.apply_edit(ctx, edit);
            }
        }
        let Some(d) = self.dialogs.get_mut::<ReadingOrderDialog>() else { return };
        let (doc_id, page, generation) = (d.doc, current_page.unwrap_or(d.page), d.generation);
        let Some(doc) = self.session.get(doc_id) else { return };
        if doc.edit_generation() != generation || page != d.page {
            let tags = Arc::new(doc.tags());
            d.blocks = Arc::new(page_blocks(doc, &tags, page));
            d.tags = tags;
            d.generation = doc.edit_generation();
            d.page = page;
        }
    }
}

impl StackDialog for ReadingOrderDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let mut form = NoFields;
        let ReadingOrderDialog { page, blocks, selected, move_earlier, .. } = self;
        let at = selected.and_then(|s| blocks.iter().position(|b| b.tag.object == s));
        let out = FormDialog::new(tl!("Fix reading order").to_string(), Bind::bound(&mut form)).buttons(FormButtons::Close).alt_resets(false).show(
            ui,
            |ui, _, _| {
                Text::new(crate::i18n::fmt(
                    tl!("Page {p}: the blocks in the order assistive technology reads them. Go to another page to see its blocks."),
                    &[("p", &(*page + 1).to_string())],
                ))
                .shade(Shade::Muted)
                .show(ui);
                if blocks.is_empty() {
                    Text::new(tl!("No tagged content on this page.").to_string()).show(ui);
                    return true;
                }
                let mut chosen = Selection::new(at.into_iter().collect(), at, at);
                let list = List::<usize>::new(tl!("Reading order"))
                    .natural_height(true)
                    .select(SelectMode::Single)
                    .selection(Bind::bound(&mut chosen))
                    .show_items(ui, &Rows(blocks.len()), &mut |key, _| {
                        let b = &blocks[*key];
                        let text = if b.text.is_empty() { tl!("(no text)").to_string() } else { b.text.clone() };
                        ListRow::new(format!("{}. {} · {text}", key + 1, b.tag.kind))
                    });
                for event in &list.events {
                    if let CollectionEvent::Selection(SelectionChange::Set(keys)) = event {
                        *selected = keys.last().and_then(|k| blocks.get(*k)).map(|b| b.tag.object);
                    }
                }
                if Button::new(tl!("Move earlier")).enabled(at.is_some_and(|a| a > 0)).show(ui).clicks > 0 {
                    *move_earlier = Some(true);
                }
                if Button::new(tl!("Move later")).enabled(at.is_some_and(|a| a + 1 < blocks.len())).show(ui).clicks > 0 {
                    *move_earlier = Some(false);
                }
                true
            },
        );
        out.closed.map(|_| DialogResult::Cancel)
    }
}
