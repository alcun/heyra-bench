//! What every screen shares: the clips and results on disk, and the one player.

use std::sync::Arc;

use bench_core::starter;
use bench_core::store::{self, Library};
use gpui::{Context, EventEmitter};

use crate::player::Player;
use crate::shell::Screen;

pub struct Bench {
    pub library: Arc<Library>,
    /// The clips inside the program, only while there's too little here to compare.
    examples: Option<Arc<Library>>,
    /// The disk has been read: until then nothing here doesn't mean there is nothing.
    pub ready: bool,
    pub player: Player,
}

/// Open another screen.
pub struct Go(pub Screen);

impl EventEmitter<Go> for Bench {}

impl Bench {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let library = Arc::new(Library { root: store::root(), ..Default::default() });
        let mut bench = Bench { library, examples: None, ready: false, player: Player::new() };
        bench.reload(cx);
        bench
    }

    /// Read the disk again after a run or a recording, and redraw whoever is watching.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let (root, had) = (self.library.root.clone(), self.examples.clone());
        let asked = root.clone();
        cx.spawn(async move |this, cx| {
            let (library, examples) = cx
                .background_executor()
                .spawn(async move {
                    let library = Library::load(&root);
                    let examples = if library.comparable() > 1 {
                        None
                    } else {
                        had.or_else(|| starter::library(&root).map_err(|e| eprintln!("{e}")).ok().map(Arc::new))
                    };
                    (library, examples)
                })
                .await;
            let _ = this.update(cx, |b, cx| {
                // Another folder's clips were put on meanwhile.
                if b.library.root != asked {
                    return;
                }
                (b.library, b.examples, b.ready) = (Arc::new(library), examples, true);
                cx.notify();
            });
        })
        .detach();
    }

    /// The clips to hear: the person's own runs, or the examples until there's one.
    pub fn to_hear(&self) -> &Arc<Library> {
        self.or_examples(1)
    }

    /// The same for judging between two models.
    pub fn to_judge(&self) -> &Arc<Library> {
        self.or_examples(2)
    }

    fn or_examples(&self, models: usize) -> &Arc<Library> {
        self.examples.as_ref().filter(|_| self.library.comparable() < models).unwrap_or(&self.library)
    }
}
