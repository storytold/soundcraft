//! The thread that engraves: it lays the last score it was given out, and draws the pages it is asked for.

use soundcraft_engrave::{Engraver, Page, Paper};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

enum Ask {
    Score { number: u64, xml: String, paper: Paper },
    Picture { number: u64, n: usize, page: Arc<Page>, width: u32 },
}

pub(super) enum Done {
    Laid { number: u64, pages: usize },
    Page { number: u64, n: usize, page: Arc<Page> },
    Picture { number: u64, n: usize, size: [usize; 2], dots: Vec<u8> },
}

impl Done {
    pub fn number(&self) -> u64 {
        match self {
            Self::Laid { number, .. } | Self::Page { number, .. } | Self::Picture { number, .. } => *number,
        }
    }
}

pub(super) struct Worker {
    asks: Sender<Ask>,
    done: Receiver<Done>,
}

impl Worker {
    pub fn start(ctx: egui::Context) -> Option<Self> {
        if cfg!(target_arch = "wasm32") {
            return None;
        }
        let (asks, asked) = channel();
        let (tell, done) = channel();
        std::thread::Builder::new().name("engraver".into()).spawn(move || work(&asked, &tell, &ctx)).ok()?;
        Some(Self { asks, done })
    }

    pub fn engrave(&self, number: u64, xml: String, paper: Paper) {
        let _ = self.asks.send(Ask::Score { number, xml, paper });
    }

    pub fn draw(&self, number: u64, n: usize, page: Arc<Page>, width: u32) {
        let _ = self.asks.send(Ask::Picture { number, n, page, width });
    }

    pub fn done(&self) -> Vec<Done> {
        self.done.try_iter().collect()
    }
}

fn work(asked: &Receiver<Ask>, tell: &Sender<Done>, ctx: &egui::Context) {
    let Some(mut engraver) = Engraver::new() else { return };
    let mut pictures: Vec<(u64, usize, Arc<Page>, u32)> = Vec::new();
    let (mut now, mut pages) = (0, 0..0);
    loop {
        let mut score = None;
        // With nothing to do it waits; else it only looks at what is new.
        let idle = pictures.is_empty() && pages.is_empty();
        let mut next = if idle { asked.recv().map_err(|_| TryRecvError::Disconnected) } else { asked.try_recv() };
        loop {
            match next {
                Ok(Ask::Score { number, xml, paper }) => score = Some((number, xml, paper)),
                Ok(Ask::Picture { number, n, page, width }) => {
                    pictures.retain(|p| (p.0, p.1) != (number, n));
                    pictures.push((number, n, page, width));
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
            next = asked.try_recv();
        }
        let done = if let Some((number, xml, paper)) = score {
            let count = engraver.load(&xml, &paper).unwrap_or(0);
            (now, pages) = (number, 0..count);
            Some(Done::Laid { number, pages: count })
        } else if !pictures.is_empty() {
            let (number, n, page, width) = pictures.remove(0);
            page.draw(width).map(|(dots, height)| Done::Picture { number, n, size: [width as usize, height as usize], dots })
        } else {
            pages.next().and_then(|n| Some(Done::Page { number: now, n, page: Arc::new(engraver.page(n)?) }))
        };
        if let Some(done) = done {
            if tell.send(done).is_err() {
                return;
            }
            ctx.request_repaint();
            ctx.request_repaint_of(super::viewport());
        }
    }
}
