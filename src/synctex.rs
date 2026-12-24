//! Links places in the PDF to lines in the source, from TeX's `.synctex.gz`.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::tools::canonical;

/// TeX's scaled points in one PDF point.
const SP_PER_POINT: f32 = 65_781.76;

/// A rectangle on a page, in PDF points from the top left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub page: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug)]
struct Line {
    tag: u32,
    line: u32,
    area: Area,
    /// `(tag, line, x)` of every mark inside this horizontal box.
    marks: Vec<(u32, u32, f32)>,
}

#[derive(Debug, Default)]
pub struct SyncTex {
    files: HashMap<u32, PathBuf>,
    lines: Vec<Line>,
}

impl SyncTex {
    pub fn load(path: &Path) -> Result<Self> {
        let file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
        let mut bytes = Vec::new();
        flate2::read::GzDecoder::new(file).read_to_end(&mut bytes)?;
        Ok(Self::parse(&String::from_utf8_lossy(&bytes)))
    }

    pub fn parse(text: &str) -> Self {
        let mut this = Self::default();
        let mut unit = 1.0;
        let mut magnification = 1000.0;
        let mut page = 0;
        // Open boxes: the index in `lines` for a horizontal one.
        let mut open: Vec<Option<usize>> = Vec::new();
        let mut last_y = 0.0;
        for row in text.lines() {
            let Some(kind) = row.chars().next() else { continue };
            let body = &row[kind.len_utf8()..];
            match kind {
                'I' => {
                    if let Some((tag, name)) = row.strip_prefix("Input:").and_then(|r| r.split_once(':'))
                        && let Ok(tag) = tag.parse()
                    {
                        this.files.insert(tag, canonical(Path::new(name)));
                    }
                }
                'U' => unit = value(row, "Unit:").unwrap_or(unit),
                'M' => magnification = value(row, "Magnification:").unwrap_or(magnification),
                '{' => {
                    page = body.parse().unwrap_or(page + 1);
                    open.clear();
                }
                '[' | '(' => {
                    let mut index = None;
                    if let Some(record) = Record::read(body, last_y) {
                        last_y = record.y;
                        if kind == '(' {
                            let points = |sp: f32| sp * unit * magnification / 1000.0 / SP_PER_POINT;
                            index = Some(this.lines.len());
                            this.lines.push(Line {
                                tag: record.tag,
                                line: record.line,
                                area: Area {
                                    page,
                                    x: points(record.x),
                                    y: points(record.y - record.height),
                                    width: points(record.width),
                                    height: points(record.height + record.depth),
                                },
                                marks: Vec::new(),
                            });
                        }
                    }
                    open.push(index);
                }
                ']' | ')' => {
                    open.pop();
                }
                'x' | 'k' | 'g' | '$' | 'h' | 'r' => {
                    if let Some(record) = Record::read(body, last_y) {
                        last_y = record.y;
                        if let Some(Some(index)) = open.last() {
                            let x = record.x * unit * magnification / 1000.0 / SP_PER_POINT;
                            this.lines[*index].marks.push((record.tag, record.line, x));
                        }
                    }
                }
                _ => {}
            }
        }
        this.lines.retain(|line| line.area.width > 0.0 && line.area.height > 0.0);
        this
    }

    /// The source file and line typeset at a point on a page.
    pub fn source_at(&self, page: usize, x: f32, y: f32) -> Option<(&Path, usize)> {
        let on_page = || self.lines.iter().filter(move |line| line.area.page == page);
        let distance = |area: &Area| {
            let dx = (area.x - x).max(x - area.x - area.width).max(0.0);
            let dy = (area.y - y).max(y - area.y - area.height).max(0.0);
            dx * dx + dy * dy
        };
        let size = |area: &Area| area.width * area.height;
        let line = on_page()
            .filter(|line| !line.marks.is_empty())
            .min_by(|a, b| {
                distance(&a.area)
                    .total_cmp(&distance(&b.area))
                    .then(size(&a.area).total_cmp(&size(&b.area)))
            })?;
        let (tag, number, _) =
            line.marks.iter().min_by(|a, b| (a.2 - x).abs().total_cmp(&(b.2 - x).abs()))?;
        Some((self.files.get(tag)?, *number as usize))
    }

    /// Where a source line ends up in the PDF. When the line itself prints
    /// nothing, the nearest line that prints something is used.
    pub fn area_of(&self, file: &Path, line: usize) -> Option<Area> {
        let file = canonical(file);
        let tags: Vec<u32> =
            self.files.iter().filter(|(_, name)| **name == file).map(|(tag, _)| *tag).collect();
        let gap = |number: u32| {
            let gap = i64::from(number) - line as i64;
            (gap.unsigned_abs(), gap < 0)
        };
        // For each printed line: how close it is, and how many of its marks agree.
        let candidates: Vec<_> = self
            .lines
            .iter()
            .filter_map(|row| {
                let marks = || {
                    row.marks
                        .iter()
                        .map(|mark| (mark.0, mark.1))
                        .chain([(row.tag, row.line)])
                        .filter(|(tag, _)| tags.contains(tag))
                        .map(|(_, number)| gap(number))
                };
                let best = marks().min()?;
                Some((best, marks().filter(|gap| *gap == best).count(), row.area))
            })
            .collect();
        let closest = candidates.iter().map(|(gap, ..)| *gap).min()?;
        let same = || candidates.iter().filter(|(gap, ..)| *gap == closest);
        // Page headers carry the number of whatever line ended the page. They hold
        // only a few marks, so a header loses against the text itself.
        let most = same().map(|(_, count, _)| *count).max()?;
        same().find(|(_, count, _)| count * 3 >= most).map(|(.., area)| *area)
    }
}

fn value(row: &str, name: &str) -> Option<f32> {
    row.strip_prefix(name)?.trim().parse().ok()
}

struct Record {
    tag: u32,
    line: u32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    depth: f32,
}

impl Record {
    /// `tag,line[,column]:x,y[:width[,height,depth]]`; `=` repeats the last y.
    fn read(body: &str, last_y: f32) -> Option<Self> {
        let mut parts = body.split(':');
        let mut link = parts.next()?.split(',');
        let (x, y) = parts.next()?.split_once(',')?;
        let mut size = parts.next().unwrap_or("").split(',').map(|n| n.parse().unwrap_or(0.0));
        Some(Self {
            tag: link.next()?.parse().ok()?,
            line: link.next()?.parse().ok()?,
            x: x.parse().ok()?,
            y: if y == "=" { last_y } else { y.parse().ok()? },
            width: size.next().unwrap_or(0.0),
            height: size.next().unwrap_or(0.0),
            depth: size.next().unwrap_or(0.0),
        })
    }
}
