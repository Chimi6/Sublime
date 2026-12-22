//! A seek's jump in Ogg: to a page shortly before the frame asked for,
//! instead of reading every page before it.
//!
//! A page states its position: the frames of its stream up to the end
//! of the last packet that ends on it. The file is bisected on the
//! positions of the audio stream's pages, and the packets of the page
//! landed on are placed by what they hold, counted back from that
//! position. A Vorbis packet's length hangs on the packet before it, so
//! the first whole packet after the jump, which only starts the overlap,
//! is counted as nothing, and the first frame decoded is where it ends:
//! what is decoded from there on is bit for bit what decoding from the
//! start gives.
//!
//! The jump is taken only when the packets agree with the positions:
//! those of the first pages of the file and those of the pages landed on
//! must each start where the one before ends, by the lengths the decoder
//! itself gives them, and the pages looked at on the way must be in
//! order. A page of a stream that did not begin the file belongs to a
//! later link of a chain, whose positions count from its own start: it
//! is taken to lie past the frame, so that the jump lands in the first
//! link, and the links after it are reached by reading on. Whatever else
//! is met (positions missing or wrong, pages lost or damaged where the
//! jump lands), the file is read from its start, as before.
//!
//! Before the jump, the way back from the page to land on to the pages
//! read at the start is looked at too: at half the page's number, at
//! half of that and so on, and page by page over the last stretch. When
//! links share a serial number their numbers and positions start again,
//! so the way leads to where the later link begins, and there a page
//! of the start's numbers, a first page or one out of order shows it.
//! In every stretch read each page's number must follow the last's, so
//! a page lost there is seen.
//!
//! What lies between the stretches is not seen. A page lost there moves
//! what a whole decode gives after it, which joins what is left; a jump
//! goes by the positions, which still count it. Only reading the whole
//! way would show it, so every jump says so in a note.

use super::{Catch, StreamPackets, demuxer};
use crate::audio::decode::{DecodeError, PacketDecoder};
use crate::io::ogg::page;
use crate::media::stream::Pages;

/// The bytes that show a page of a file of one stream, and those read
/// when they hold none of the audio's (pictures lie between).
const PROBE_BYTES: u64 = 64 << 10;
const FAR_PROBE_BYTES: u64 = 1 << 20;

/// A position about this far on or nearer is read on to: the probes and
/// the landing would read more.
const NEAR_BYTES: u64 = 512 << 10;

/// The pages whose packets are checked against their positions, at the
/// file's start and where a jump lands. A link's last page may be cut
/// short, so of three at least two are held to theirs.
const CHECKED_PAGES: u32 = 3;

/// The most pages of the file read for those: other streams' pages lie
/// between.
const MAX_CHECK_STEPS: u32 = 1 << 12;

/// The pages of one probe whose checksum may fail before it is given
/// up: bytes that only look like pages are not summed without end.
const MAX_FALSE_PAGES: u32 = 64;

/// The bytes read at each point, the least that shows a page. Every page
/// takes less than the third.
const REACHES: [u64; 6] = [
    16 << 10,
    32 << 10,
    PROBE_BYTES,
    128 << 10,
    256 << 10,
    FAR_PROBE_BYTES,
];

/// The start of the file that is looked at page by page before a jump:
/// what a demuxer's first read has anyway.
const HEAD_BYTES: u64 = 256 << 10;

/// The last stretch of the way back, looked at page by page too.
const WALKED_BYTES: u64 = PROBE_BYTES * 2;

/// The most points looked at on the way back from the landing: each
/// about halves the page number, so a file in order needs far fewer.
const MAX_WAY_STEPS: u32 = 40;

/// What a decoding that jumped says.
const JUMPED: &str = "the start was found by the Ogg pages' positions without reading all before \
it: if pages are missing there, what is given lies later than in a whole decode";

/// How far a jump has come. Every stage reads before it changes
/// anything, so a read that waits has it taken again from where it was.
#[derive(Default)]
pub(super) struct Paging {
    stage: Stage,
    /// The time of the stream's first packet: the decode line's start.
    first: i64,
    /// The pages that gave packets since the stage began, and the pages
    /// read.
    gave: u32,
    steps: u32,
    /// The last page of the file's start, up to which every page was
    /// looked at.
    head: Place,
    /// The page of the audio nearest the start the bisection met.
    met: Option<Place>,
}

#[derive(Default, Clone, Copy)]
enum Stage {
    /// Reading the first pages.
    #[default]
    Start,
    /// Bisecting between a page before the position wanted and one, or
    /// the end of the file, past it.
    Bisecting {
        low: Place,
        high: Place,
    },
    /// Looking at the way back from the page to land on: from `upper`
    /// on it is in order.
    Proving {
        landing: Place,
        upper: Place,
        steps: u32,
    },
    /// Moved to a page: its packets are to be placed.
    Jumped,
    Done,
}

/// A page of the audio: where it starts, its position and its number.
#[derive(Default, Clone, Copy)]
struct Place {
    offset: u64,
    granule: u64,
    sequence: u32,
    /// The bytes of the file to a page of the audio about there.
    spacing: u64,
}

/// What a stretch of the file shows of a position's place.
#[derive(Debug, Default, PartialEq, Eq)]
struct Found {
    /// The last pages at or before the position, the latest first: each
    /// one's offset in the stretch, its position and its number.
    before: [Option<(usize, u64, u32)>; CHECKED_PAGES as usize],
    /// A page past it, or of a later link: its offset, and its position
    /// and number when it is the audio's.
    after: Option<(usize, Option<(u64, u32)>)>,
    /// The audio's pages are not in order, or one is missing.
    disordered: bool,
    /// The first page of the audio that states a position.
    first: Option<(usize, u64, u32)>,
    /// The offsets and numbers of the audio's first and last pages,
    /// positions or none, and the bytes of the last.
    ends: Option<((usize, u32), (usize, u32))>,
    last_length: usize,
}

impl Found {
    /// The page to land on: the earliest kept, so that those to check
    /// follow it.
    fn landing(&self) -> Option<(usize, u64, u32)> {
        self.before.iter().rev().find_map(|page| *page)
    }

    /// The bytes of the file to a page of the audio.
    fn spacing(&self) -> u64 {
        match self.ends {
            Some(((from, first), (to, last))) if last > first => {
                (to - from) as u64 / u64::from(last - first)
            }
            _ => self.last_length as u64,
        }
    }

    /// Whether the stretch holds the audio's pages from number `from` up
    /// to the one before `to`, and nothing of another link.
    fn holds_all(&self, from: &Place, to: &Place) -> bool {
        if self.disordered || self.after.is_some() {
            return false;
        }
        let numbered = match self.ends {
            Some(((_, first), (_, last))) => {
                first == from.sequence && last.checked_add(1) == Some(to.sequence)
            }
            None => from.sequence == to.sequence,
        };
        numbered && self.lies_between(from, to)
    }

    /// Whether the positions stated lie between those of two pages.
    fn lies_between(&self, from: &Place, to: &Place) -> bool {
        self.first
            .is_none_or(|(_, granule, _)| granule >= from.granule)
            && self.before[0].is_none_or(|(_, granule, _)| granule <= to.granule)
    }
}

/// Looks through `held` for the pages of `pages` around position `aim`.
fn look(held: &[u8], pages: &Pages, aim: u64) -> Found {
    let mut found = Found::default();
    let mut refused = 0u32;
    let mut at = 0usize;
    while let Some(skipped) = held.get(at..).and_then(|rest| {
        rest.windows(page::CAPTURE.len())
            .position(|bytes| bytes == page::CAPTURE)
    }) {
        at += skipped;
        let rest = &held[at..];
        let Some(header) = page::parse_header(rest) else {
            at += page::CAPTURE.len();
            continue;
        };
        let Some(table) = rest.get(page::HEADER_BYTES..page::HEADER_BYTES + header.segments) else {
            break;
        };
        let body: usize = table.iter().map(|size| usize::from(*size)).sum();
        let length = page::HEADER_BYTES + header.segments + body;
        // A page that runs past the stretch cannot be summed: it is
        // taken at its word, which the landing is checked by.
        if let Some(whole) = rest.get(..length)
            && page::page_crc(whole) != header.checksum
        {
            refused += 1;
            if refused > MAX_FALSE_PAGES {
                break;
            }
            at += page::CAPTURE.len();
            continue;
        }
        let begins = header.flags & page::BEGINNING != 0;
        if begins || !pages.serials.contains(&header.serial) {
            found.after = Some((at, None));
            break;
        }
        if header.serial == pages.serial {
            let here = (at, header.sequence);
            let follows = |(_, (_, last)): ((usize, u32), (usize, u32))| {
                last.checked_add(1) == Some(header.sequence)
            };
            if !found.ends.is_none_or(follows) {
                found.disordered = true;
                break;
            }
            found.ends = Some((found.ends.map_or(here, |(first, _)| first), here));
            found.last_length = length;
        }
        if header.serial == pages.serial && header.granule != page::NO_GRANULE {
            if found.before[0].is_some_and(|(_, granule, _)| granule > header.granule) {
                found.disordered = true;
                break;
            }
            found
                .first
                .get_or_insert((at, header.granule, header.sequence));
            if header.granule > aim {
                found.after = Some((at, Some((header.granule, header.sequence))));
                break;
            }
            found.before.rotate_right(1);
            found.before[0] = Some((at, header.granule, header.sequence));
        }
        at += length;
    }
    found
}

impl StreamPackets {
    /// Jumps, when it can, to a page shortly before decode-line frame
    /// `frame`, with what was passed (`passed`) set to where decoding
    /// from there starts. Leaves the reading where it was, or at the
    /// file's start, when it cannot.
    pub(super) fn land_on_page(
        &mut self,
        frame: u64,
        decoder: &dyn PacketDecoder,
    ) -> Result<(), DecodeError> {
        loop {
            match self.paging.stage {
                Stage::Done => return Ok(()),
                Stage::Start => self.paging.stage = self.first_pages(frame, decoder)?,
                Stage::Bisecting { low, high } => {
                    self.paging.stage = self.halve(low, high, frame, decoder)?;
                }
                Stage::Proving {
                    landing,
                    upper,
                    steps,
                } => {
                    self.paging.stage = self.prove(landing, upper, steps)?;
                }
                Stage::Jumped => {
                    let place = match self.gather_pages(decoder.warmup() as usize) {
                        Ok(()) => self
                            .landed(decoder)
                            .filter(|place| *place <= frame && self.warmed(*place, frame, decoder)),
                        Err(error) if error.waits() => return Err(error),
                        // Damage: met again where a whole decode meets it.
                        Err(_) => None,
                    };
                    match place {
                        Some(place) => {
                            self.passed = place;
                            self.notes.push(JUMPED.to_string());
                        }
                        None => self.start_over(),
                    }
                    self.paging.stage = Stage::Done;
                }
            }
        }
    }

    /// The file read again from its start, as if it had not been read.
    fn start_over(&mut self) {
        self.reader = demuxer(self.container, &self.bytes);
        self.catch = Catch {
            wanted: self.catch.wanted,
            ..Catch::default()
        };
        self.notes.clear();
        self.ended = false;
        self.passed = 0;
    }

    /// Reads on until enough pages gave packets to check, and more than
    /// `packets` are held.
    fn gather_pages(&mut self, packets: usize) -> Result<(), DecodeError> {
        while (self.paging.gave < CHECKED_PAGES || self.catch.queue.len() <= packets)
            && self.paging.steps < MAX_CHECK_STEPS
            && !self.ended
        {
            let held = self.catch.queue.len();
            self.step()?;
            self.paging.steps += 1;
            let mut added = self.catch.queue.iter().skip(held).peekable();
            if added.peek().is_none() {
                continue;
            }
            if added.any(|queued| queued.restart.is_some()) {
                // The first link is over: too few pages of it were left.
                break;
            }
            self.paging.gave += 1;
        }
        Ok(())
    }

    /// Where on the decode line the first packet held lies (for Vorbis
    /// after a jump, where it ends), when the packets held are of pages
    /// enough and each starts where the one before ends.
    fn landed(&self, decoder: &dyn PacketDecoder) -> Option<u64> {
        if self.paging.gave < CHECKED_PAGES {
            return None;
        }
        let mut before: Option<(&[u8], i64)> = None;
        for queued in &self.catch.queue {
            let frames = match before {
                Some((earlier, _)) => decoder.frames_after(earlier, &queued.data)?,
                None if decoder.starts_empty() => 0,
                None => decoder.frames_in(&queued.data)?,
            };
            if before.is_some_and(|(_, end)| end != queued.pts) {
                return None;
            }
            before = Some((&queued.data, queued.pts.checked_add(i64::from(frames))?));
        }
        let start = self.catch.queue.front()?.pts;
        let start = start.checked_sub(self.paging.first)?;
        u64::try_from(start).ok()
    }

    /// Whether the decoder's warm-up packets, and the one after them,
    /// end before `frame` when the first held starts at `place`: a jump
    /// too close would leave the decoder cold.
    fn warmed(&self, place: u64, frame: u64, decoder: &dyn PacketDecoder) -> bool {
        let warmup = decoder.warmup() as usize;
        if warmup == 0 {
            return true;
        }
        let ends = self
            .catch
            .queue
            .iter()
            .take(warmup + 1)
            .try_fold(place, |end, queued| {
                let frames = decoder.frames_in(&queued.data)?;
                end.checked_add(u64::from(frames))
            });
        self.catch.queue.len() > warmup && ends.is_some_and(|end| end <= frame)
    }

    /// The position a page to land on must not be past: `frame` less the
    /// decoder's warm-up and a margin. `None` when there is none.
    fn page_aim(&self, frame: u64, decoder: &dyn PacketDecoder) -> Option<i64> {
        // An Opus packet is at most 120 ms; 20 ms is the usual.
        let packet = self
            .catch
            .queue
            .iter()
            .filter_map(|queued| decoder.frames_in(&queued.data))
            .max()
            .map_or(1152, |frames| u64::from(frames).max(1152));
        let warmup = u64::from(decoder.warmup());
        let margin = (warmup + 2)
            .saturating_mul(packet)
            .saturating_add(self.rate / 4);
        let target = i64::try_from(frame.checked_sub(margin)?).ok()?;
        self.paging.first.checked_add(target)
    }

    /// Reads the first pages, and says where to look when the frame lies
    /// well past them.
    fn first_pages(
        &mut self,
        frame: u64,
        decoder: &dyn PacketDecoder,
    ) -> Result<Stage, DecodeError> {
        while self.catch.queue.is_empty() && !self.ended {
            self.step()?;
        }
        let Some(first) = self.catch.queue.front() else {
            return Ok(Stage::Done);
        };
        if first.restart.is_some() {
            return Ok(Stage::Done);
        }
        self.paging.first = first.pts;
        self.paging.gave = self.paging.gave.max(1);
        if self.page_aim(frame, decoder).is_none() {
            return Ok(Stage::Done);
        }
        match self.gather_pages(0) {
            Ok(()) => {}
            Err(error) if error.waits() => return Err(error),
            // Damage that may lie past the frames asked for: met again
            // where a whole decode meets it.
            Err(_) => {
                self.start_over();
                return Ok(Stage::Done);
            }
        }
        if self.landed(decoder).is_none() {
            return Ok(Stage::Done);
        }
        let last = self.catch.queue.back().map_or(0, |queued| queued.pts);
        let Some(aim) = self.page_aim(frame, decoder).filter(|aim| *aim > last) else {
            return Ok(Stage::Done);
        };
        let Some(pages) = self.catch.track.and_then(|track| self.reader.pages(track)) else {
            return Ok(Stage::Done);
        };
        // The last page read where it is of the audio's stream: no page
        // before it may be past it.
        let granule = match self.last_page {
            Some(Some((granule, serial))) if serial == pages.serial => granule,
            _ => i64::MAX as u64,
        };
        let length = self.bytes.length();
        let about = u64::try_from(aim).map_or(0, |aim| super::rescale(length, granule, aim));
        if granule != i64::MAX as u64 && about <= pages.next.saturating_add(NEAR_BYTES) {
            return Ok(Stage::Done);
        }
        let low = Place {
            offset: pages.next,
            granule: u64::try_from(last.min(aim)).unwrap_or(0),
            sequence: pages.sequence,
            spacing: 0,
        };
        let Some(head) = self.walked_head(low, &pages)? else {
            return Ok(Stage::Done);
        };
        self.paging.head = head;
        self.paging.met = None;
        let high = Place {
            offset: length,
            granule,
            sequence: u32::MAX,
            spacing: 0,
        };
        Ok(Stage::Bisecting { low, high })
    }

    /// One step of the bisection: the range narrowed, or the jump.
    fn halve(
        &mut self,
        low: Place,
        high: Place,
        frame: u64,
        decoder: &dyn PacketDecoder,
    ) -> Result<Stage, DecodeError> {
        let track = self.catch.track;
        let (Some(aim), Some(pages)) = (
            self.page_aim(frame, decoder)
                .and_then(|aim| u64::try_from(aim).ok()),
            track.and_then(|track| self.reader.pages(track)),
        ) else {
            return Ok(Stage::Done);
        };
        if high.offset.saturating_sub(low.offset) <= PROBE_BYTES * 2 {
            return Ok(self.way_to(low, &pages));
        }
        let middle = low.offset + (high.offset - low.offset) / 2;
        let found = self.look_from(middle, high.offset, &REACHES, &pages, aim)?;
        // Every page between two others lies between them in position and
        // number, and a file of one stream has room for no fewer pages
        // before this one than their greatest size allows: another link
        // under the same serial number, or positions that are wrong.
        let ordered = |offset: usize, granule: u64, sequence: u32| {
            let offset = middle + offset as u64;
            let room = (u64::from(sequence) + 1).saturating_mul(page::MAX_PAGE_BYTES as u64);
            (low.granule..=high.granule).contains(&granule)
                && (low.sequence..=high.sequence).contains(&sequence)
                && (pages.serials.len() > 1 || offset <= room)
        };
        let before_fits = found
            .before
            .iter()
            .flatten()
            .all(|(offset, granule, sequence)| ordered(*offset, *granule, *sequence));
        let after_fits = match found.after {
            Some((offset, Some((granule, sequence)))) => ordered(offset, granule, sequence),
            _ => true,
        };
        if found.disordered || !before_fits || !after_fits {
            return Ok(Stage::Done);
        }
        let below = found.landing().map(|(offset, granule, sequence)| Place {
            offset: middle + offset as u64,
            granule,
            sequence,
            spacing: found.spacing(),
        });
        if let Some((offset, granule, sequence)) = found.first
            && self
                .paging
                .met
                .is_none_or(|met| middle + (offset as u64) < met.offset)
        {
            self.paging.met = Some(Place {
                offset: middle + offset as u64,
                granule,
                sequence,
                spacing: found.spacing(),
            });
        }
        // Too few pages before a later link to check: earlier ones.
        let scant = found.before.contains(&None) && matches!(found.after, Some((_, None)));
        Ok(match below.filter(|_| !scant) {
            Some(below) if found.after.is_some() => return Ok(self.way_to(below, &pages)),
            Some(below) => Stage::Bisecting { low: below, high },
            // Past the position, a later link, or no page of the
            // audio's: the range is narrowed from above.
            None => {
                let (granule, sequence) = found
                    .after
                    .and_then(|(_, place)| place)
                    .unwrap_or((high.granule, high.sequence));
                let high = Place {
                    offset: middle,
                    granule,
                    sequence,
                    spacing: 0,
                };
                Stage::Bisecting { low, high }
            }
        })
    }

    /// Looks for pages from `offset` on, as many bytes as the first of
    /// `reaches` that shows any, and none from `end` on.
    fn look_from(
        &mut self,
        offset: u64,
        end: u64,
        reaches: &[u64],
        pages: &Pages,
        aim: u64,
    ) -> Result<Found, DecodeError> {
        let mut found = Found::default();
        for reach in reaches {
            let wanted = end.saturating_sub(offset).min(*reach);
            let mut held = vec![0u8; wanted as usize];
            self.bytes.sparing(Some(REACHES[0]));
            let read = self.bytes.read_at(offset, &mut held);
            self.bytes.sparing(None);
            held.truncate(read?);
            found = look(&held, pages, aim);
            if found != Found::default() || wanted < *reach {
                break;
            }
        }
        self.bytes.progress();
        Ok(found)
    }

    /// The last page of the file's start, when from `next` on to there
    /// no page is missing and no link begins.
    fn walked_head(&mut self, next: Place, pages: &Pages) -> Result<Option<Place>, DecodeError> {
        let bytes = HEAD_BYTES.saturating_sub(next.offset);
        let found = self.look_from(
            next.offset,
            self.bytes.length(),
            &[bytes],
            pages,
            page::NO_GRANULE,
        )?;
        let Some(((_, first), _)) = found.ends else {
            return Ok(found.after.is_none().then_some(next));
        };
        if found.disordered || found.after.is_some() || first != next.sequence {
            return Ok(None);
        }
        Ok(Some(found.before[0].map_or(
            next,
            |(offset, granule, sequence)| Place {
                offset: next.offset + offset as u64,
                granule,
                sequence,
                spacing: 0,
            },
        )))
    }

    /// The way back from the page at `place`, unless the reading is
    /// there already. The bisection was on it where it met a page
    /// before that one.
    fn way_to(&self, place: Place, pages: &Pages) -> Stage {
        if place.offset <= pages.next {
            return Stage::Done;
        }
        let met = self.paging.met.filter(|met| {
            met.offset < place.offset
                && met.sequence < place.sequence
                && met.granule <= place.granule
        });
        Stage::Proving {
            landing: place,
            upper: met.unwrap_or(place),
            steps: 0,
        }
    }

    /// One step of the way back from `landing`: a page of about half
    /// `upper`'s number, or the last stretch and the jump. No jump when
    /// what is met does not lie in order between the start and `upper`.
    fn prove(&mut self, landing: Place, upper: Place, steps: u32) -> Result<Stage, DecodeError> {
        let head = self.paging.head;
        let Some(pages) = self.catch.track.and_then(|track| self.reader.pages(track)) else {
            return Ok(Stage::Done);
        };
        if landing.offset <= head.offset {
            return self.go_to_page(landing);
        }
        let (Some(gap), Some(between)) = (
            upper.offset.checked_sub(head.offset),
            upper.sequence.checked_sub(head.sequence),
        ) else {
            return Ok(Stage::Done);
        };
        let no_aim = page::NO_GRANULE;
        if gap <= WALKED_BYTES {
            let found =
                self.look_from(head.offset, upper.offset, &[WALKED_BYTES], &pages, no_aim)?;
            if !found.holds_all(&head, &upper) {
                return Ok(Stage::Done);
            }
            return self.go_to_page(landing);
        }
        let between = u64::from(between);
        let crowded =
            pages.serials.len() == 1 && between.saturating_mul(page::MAX_PAGE_BYTES as u64) < gap;
        if between == 0 || crowded || steps >= MAX_WAY_STEPS {
            return Ok(Stage::Done);
        }
        // By the pages' own size where that is less than the average up
        // to here, which a link before this one would swell. Among other
        // streams' pages the few in one stretch do not tell.
        let average = gap / between;
        let spacing = if pages.serials.len() > 1 {
            average
        } else {
            upper.spacing.min(average)
        };
        let back = (between / 2)
            .saturating_mul(spacing)
            // A little before where a page starts, by their size.
            .saturating_add(spacing / 8)
            .clamp(PROBE_BYTES, gap);
        let from = upper.offset - back;
        let found = self.look_from(from, upper.offset, &REACHES, &pages, no_aim)?;
        if found == Found::default() {
            // Other streams' pages only: on from before them.
            return Ok(Stage::Proving {
                landing,
                upper: Place {
                    offset: from,
                    ..upper
                },
                steps: steps + 1,
            });
        }
        let (Some((offset, granule, sequence)), Some(((_, first), (_, last)))) =
            (found.first, found.ends)
        else {
            return Ok(Stage::Done);
        };
        if found.disordered
            || found.after.is_some()
            || first < head.sequence
            || last >= upper.sequence
            || !found.lies_between(&head, &upper)
        {
            return Ok(Stage::Done);
        }
        Ok(Stage::Proving {
            landing,
            upper: Place {
                offset: from + offset as u64,
                granule,
                sequence,
                spacing: found.spacing(),
            },
            steps: steps + 1,
        })
    }

    /// Jumps to the page at `place`.
    fn go_to_page(&mut self, place: Place) -> Result<Stage, DecodeError> {
        if !self.reader.jump(place.offset)? {
            return Ok(Stage::Done);
        }
        self.catch.queue.clear();
        self.catch.restart = None;
        self.ended = false;
        self.paging.gave = 0;
        self.paging.steps = 0;
        Ok(Stage::Jumped)
    }
}
