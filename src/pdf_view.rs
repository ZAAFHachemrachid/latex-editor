//! The PDF preview. Pages are drawn on worker threads, and only near the view.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{prelude::FluentBuilder as _, *};
use hayro::hayro_syntax::Pdf;

use crate::synctex::Area;

const GAP: f32 = 12.0;
const MARGIN: f32 = 16.0;
const WORKERS: usize = 3;
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 3.0;
/// The light theme's accent. Pages are white in both themes.
const PAGE_MARK: Hsla = Hsla { h: 0.437, s: 0.55, l: 0.27, a: 1.0 };
/// CSS-like pixels per PDF point at 100 %.
const BASE_SCALE: f32 = 96.0 / 72.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zoom {
    FitWidth,
    Fixed(f32),
}

pub enum PdfEvent {
    /// A click, in PDF points from the page's top left corner. Pages count from 1.
    Clicked { page: usize, x: f32, y: f32 },
}

#[derive(Clone, Copy, PartialEq)]
struct Request {
    page: usize,
    scale: f32,
}

/// The pages still to draw, most wanted first. Shared with the workers.
#[derive(Default)]
struct Queue {
    state: Mutex<QueueState>,
    changed: Condvar,
}

#[derive(Default)]
struct QueueState {
    wanted: Vec<Request>,
    running: Vec<Request>,
    closed: bool,
}

/// Stops the workers when the document is replaced.
struct Document {
    pages: Vec<(f32, f32)>,
    queue: Arc<Queue>,
    _results: Task<()>,
}

impl Drop for Document {
    fn drop(&mut self) {
        self.queue.state.lock().unwrap().closed = true;
        self.queue.changed.notify_all();
    }
}

struct Drawn {
    scale: f32,
    /// False once a newer document replaced the one this picture shows.
    current: bool,
    image: Arc<RenderImage>,
}

pub struct PdfView {
    document: Option<Document>,
    drawn: HashMap<usize, Drawn>,
    zoom: Zoom,
    scroll: ScrollHandle,
    mark: Option<Area>,
    /// Where the line under the text cursor is printed.
    caret: Option<Area>,
    _mark_timer: Task<()>,
}

impl EventEmitter<PdfEvent> for PdfView {}

/// Page sizes in points, or an error for a damaged file.
pub fn page_sizes(bytes: &Arc<Vec<u8>>) -> anyhow::Result<Vec<(f32, f32)>> {
    let pdf = Pdf::new(bytes.clone()).map_err(|problem| anyhow::anyhow!("Cannot read the PDF: {problem:?}"))?;
    Ok(pdf.pages().iter().map(|page| page.render_dimensions()).collect())
}

/// Draws one page as the blue-green-red-alpha pixels GPUI wants.
fn draw<'a>(pdf: &'a Pdf, cache: &hayro::RenderCache<'a>, request: Request) -> Option<RenderImage> {
    let page = pdf.pages().get(request.page)?;
    let pixmap = hayro::render(
        page,
        cache,
        &Default::default(),
        &Default::default(),
        &hayro::PixmapSettings {
            x_scale: request.scale,
            y_scale: request.scale,
            bg_color: hayro::vello_cpu::color::palette::css::WHITE,
        },
    );
    let (width, height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
    // The page is opaque white underneath, so premultiplied alpha changes nothing.
    let mut bytes = pixmap.data_as_u8_slice().to_vec();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(width, height, bytes)?;
    Some(RenderImage::new(smallvec::smallvec![image::Frame::new(buffer)]))
}

fn work(bytes: Arc<Vec<u8>>, queue: Arc<Queue>, results: async_channel::Sender<(Request, RenderImage)>) {
    let Ok(pdf) = Pdf::new(bytes) else { return };
    let cache = hayro::RenderCache::new();
    loop {
        let request = {
            let mut state = queue.state.lock().unwrap();
            loop {
                if state.closed {
                    return;
                }
                if !state.wanted.is_empty() {
                    break;
                }
                state = queue.changed.wait(state).unwrap();
            }
            let request = state.wanted.remove(0);
            state.running.push(request);
            request
        };
        // A page the renderer cannot handle must not take the preview down.
        let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| draw(&pdf, &cache, request)));
        if let Ok(Some(image)) = image {
            // The request stays in `running` until the view has the picture.
            if results.send_blocking((request, image)).is_err() {
                return;
            }
        }
    }
}

impl PdfView {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self {
            document: None,
            drawn: HashMap::new(),
            zoom: Zoom::FitWidth,
            scroll: ScrollHandle::new(),
            mark: None,
            caret: None,
            _mark_timer: Task::ready(()),
        }
    }

    /// Shows a new version of the PDF. The place and the old pictures stay
    /// until new ones are ready, so the page does not flash.
    pub fn show(&mut self, bytes: Arc<Vec<u8>>, pages: Vec<(f32, f32)>, cx: &mut Context<Self>) {
        let queue = Arc::new(Queue::default());
        let (sender, results) = async_channel::unbounded();
        for _ in 0..WORKERS {
            let (bytes, queue, sender) = (bytes.clone(), queue.clone(), sender.clone());
            std::thread::spawn(move || work(bytes, queue, sender));
        }
        for drawn in self.drawn.values_mut() {
            drawn.current = false;
        }
        let count = pages.len();
        self.drop_images(|page| page < count, cx);
        self.mark = None;
        self.document = Some(Document {
            pages,
            queue,
            _results: cx.spawn(async move |this, cx| {
                while let Ok((request, image)) = results.recv().await {
                    let shown = this.update(cx, |this, cx| {
                        if let Some(document) = &this.document {
                            document.queue.state.lock().unwrap().running.retain(|r| *r != request);
                        }
                        let drawn = Drawn { scale: request.scale, current: true, image: Arc::new(image) };
                        if let Some(old) = this.drawn.insert(request.page, drawn) {
                            cx.drop_image(old.image, None);
                        }
                        cx.notify();
                    });
                    if shown.is_err() {
                        return;
                    }
                }
            }),
        });
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.document = None;
        self.mark = None;
        self.caret = None;
        self.drop_images(|_| false, cx);
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    fn drop_images(&mut self, keep: impl Fn(usize) -> bool, cx: &mut Context<Self>) {
        let gone: Vec<usize> = self.drawn.keys().copied().filter(|page| !keep(*page)).collect();
        for page in gone {
            if let Some(drawn) = self.drawn.remove(&page) {
                cx.drop_image(drawn.image, None);
            }
        }
    }

    pub fn page_count(&self) -> usize {
        self.document.as_ref().map_or(0, |document| document.pages.len())
    }

    /// The page in the middle of the view, counted from 1.
    pub fn current_page(&self) -> usize {
        let middle = f32::from(self.scroll.bounds().size.height) / 2.0 - f32::from(self.scroll.offset().y);
        let scale = self.scale();
        let mut top = MARGIN;
        for (index, (_, height)) in self.pages().iter().enumerate() {
            top += height * scale + GAP;
            if middle < top {
                return index + 1;
            }
        }
        self.page_count()
    }

    fn pages(&self) -> &[(f32, f32)] {
        self.document.as_ref().map_or(&[], |document| &document.pages)
    }

    /// Logical pixels per PDF point.
    fn scale(&self) -> f32 {
        match self.zoom {
            Zoom::Fixed(zoom) => zoom * BASE_SCALE,
            Zoom::FitWidth => {
                let view = f32::from(self.scroll.bounds().size.width);
                let widest = self.pages().iter().map(|page| page.0).fold(1.0, f32::max);
                if view <= 0.0 {
                    BASE_SCALE
                } else {
                    ((view - 2.0 * MARGIN) / widest).clamp(MIN_ZOOM * BASE_SCALE, MAX_ZOOM * BASE_SCALE)
                }
            }
        }
    }

    pub fn percent(&self) -> u32 {
        (self.scale() / BASE_SCALE * 100.0).round() as u32
    }

    pub fn zoom(&self) -> Zoom {
        self.zoom
    }

    /// Changes the zoom and keeps the middle of the view in place.
    pub fn set_zoom(&mut self, zoom: Zoom, cx: &mut Context<Self>) {
        let before = self.scale();
        self.zoom = match zoom {
            Zoom::Fixed(zoom) => Zoom::Fixed(zoom.clamp(MIN_ZOOM, MAX_ZOOM)),
            fit => fit,
        };
        let ratio = self.scale() / before;
        let half = self.scroll.bounds().size.height / 2.0;
        let offset = self.scroll.offset();
        self.scroll.set_offset(point(offset.x, ((offset.y - half) * ratio + half).min(px(0.))));
        cx.notify();
    }

    pub fn step_zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        self.set_zoom(Zoom::Fixed(self.scale() / BASE_SCALE * factor), cx);
    }

    fn page_top(&self, page: usize) -> f32 {
        let scale = self.scale();
        MARGIN + self.pages()[..page].iter().map(|(_, height)| height * scale + GAP).sum::<f32>()
    }

    /// Scrolls to a place found through SyncTeX and marks it for a moment.
    pub fn reveal(&mut self, area: Area, cx: &mut Context<Self>) {
        if area.page == 0 || area.page > self.page_count() {
            return;
        }
        let scale = self.scale();
        let y = self.page_top(area.page - 1) + area.y * scale;
        let view = f32::from(self.scroll.bounds().size.height);
        let shown = -f32::from(self.scroll.offset().y);
        if y < shown + 40.0 || y + area.height * scale > shown + view - 40.0 {
            self.scroll.set_offset(point(self.scroll.offset().x, px((view / 3.0 - y).min(0.0))));
        }
        self.mark = Some(area);
        self._mark_timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1800)).await;
            let _ = this.update(cx, |this, cx| {
                this.mark = None;
                cx.notify();
            });
        });
        cx.notify();
    }

    pub fn set_caret(&mut self, area: Option<Area>, cx: &mut Context<Self>) {
        if self.caret != area {
            self.caret = area;
            cx.notify();
        }
    }

    /// Asks the workers for the pages in `near` that have no sharp picture yet.
    fn request(&mut self, near: std::ops::Range<usize>, scale: f32, cx: &mut Context<Self>) {
        self.drop_images(|page| near.contains(&page), cx);
        let Some(document) = &self.document else { return };
        let middle = self.current_page().saturating_sub(1);
        let mut state = document.queue.state.lock().unwrap();
        let mut wanted: Vec<Request> = near
            .filter(|page| !self.drawn.get(page).is_some_and(|drawn| drawn.current && drawn.scale == scale))
            .map(|page| Request { page, scale })
            .filter(|request| !state.running.contains(request))
            .collect();
        wanted.sort_by_key(|request| request.page.abs_diff(middle));
        state.wanted = wanted;
        drop(state);
        document.queue.changed.notify_all();
    }
}

impl Render for PdfView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.scroll.bounds();
        if bounds.size.width <= px(0.) && self.document.is_some() {
            // The first frame does not know its size yet; draw again with it.
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let scale = self.scale();
        let view_height = f32::from(bounds.size.height).max(400.0);
        let top = -f32::from(self.scroll.offset().y);
        let widest = self.pages().iter().map(|page| page.0 * scale).fold(0.0, f32::max);
        let width = (widest + 2.0 * MARGIN).max(f32::from(bounds.size.width));

        let mut y = MARGIN;
        let mut shown = Vec::new();
        for (index, &(page_width, page_height)) in self.pages().iter().enumerate() {
            let height = page_height * scale;
            // One view height above and below is kept ready for scrolling.
            if y + height > top - view_height && y < top + 2.0 * view_height {
                shown.push((index, (width - page_width * scale) / 2.0, y, page_width * scale, height));
            }
            y += height + GAP;
        }
        let near = match (shown.first(), shown.last()) {
            (Some(first), Some(last)) => first.0..last.0 + 1,
            _ => 0..0,
        };
        self.request(near, scale * window.scale_factor(), cx);

        let pages = shown.into_iter().map(|(index, x, y, page_width, page_height)| {
            let mark = self.mark.filter(|mark| mark.page == index + 1);
            // A line such as \end{document} stands for the whole column. That points nowhere.
            let caret = self
                .caret
                .filter(|caret| caret.page == index + 1 && caret.height * scale < page_height / 3.0);
            div()
                .id(("page", index))
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(page_width))
                .h(px(page_height))
                .bg(white())
                .shadow_sm()
                .when_some(self.drawn.get(&index), |page, drawn| {
                    page.child(img(drawn.image.clone()).size_full().object_fit(ObjectFit::Fill))
                })
                .when_some(mark, |page, mark| {
                    page.child(
                        div()
                            .absolute()
                            .left(px(mark.x * scale - 3.0))
                            .top(px(mark.y * scale - 2.0))
                            .w(px(mark.width * scale + 6.0))
                            .h(px(mark.height * scale + 4.0))
                            .rounded(px(3.))
                            .bg(PAGE_MARK.opacity(0.2)),
                    )
                })
                // A change bar beside the printed line, as in a corrected proof.
                .when_some(caret, |page, caret| {
                    page.child(
                        div()
                            .absolute()
                            .left(px(caret.x * scale - 7.0))
                            .top(px(caret.y * scale - 1.0))
                            .w(px(2.5))
                            .h(px(caret.height * scale + 2.0))
                            .bg(PAGE_MARK),
                    )
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        let origin = this.scroll.bounds().origin + this.scroll.offset();
                        let scale = this.scale();
                        cx.emit(PdfEvent::Clicked {
                            page: index + 1,
                            x: (f32::from(event.position.x - origin.x) - x) / scale,
                            y: (f32::from(event.position.y - origin.y) - y) / scale,
                        });
                    }),
                )
        });

        div()
            .id("pdf-scroll")
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .bg(cx.theme().muted)
            .child(
                div()
                    .relative()
                    .w(px(width))
                    .h(px(y + MARGIN - GAP))
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                        if event.modifiers.secondary(cx) {
                            let delta = f32::from(event.delta.pixel_delta(px(20.)).y);
                            if delta != 0.0 {
                                this.step_zoom(if delta > 0.0 { 1.1 } else { 1.0 / 1.1 }, cx);
                            }
                            cx.stop_propagation();
                        }
                    }))
                    .children(pages),
            )
    }
}
