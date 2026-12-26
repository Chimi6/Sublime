//! A traced drawing written as SVG: one path a layer, in the shortest
//! form of each command, with a view box and nothing else.

use std::io::{self, Write};

use crate::draw::geom::{Point, Segment};
use crate::trace::Drawing;

/// Writes `drawing` to `output`.
pub fn write_svg(drawing: &Drawing, output: &mut dyn Write) -> io::Result<()> {
    let (width, height) = (drawing.width, drawing.height);
    // Squares are counted in squares, and have no soft sides: between two
    // that meet, a renderer would let what is behind them show through.
    let size = drawing.pixel_size.unwrap_or(1).max(1);
    let (columns, rows) = (width / size, height / size);
    let sides = if drawing.pixel_size.is_some() {
        " shape-rendering=\"crispEdges\""
    } else {
        ""
    };
    writeln!(
        output,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {columns} {rows}\"{sides}>"
    )?;
    // Hundredths of a pixel, or tenths where the picture is large enough
    // that nobody could tell.
    let scale = if width.max(height) > 2048 {
        10.0
    } else {
        100.0
    };
    for layer in &drawing.layers {
        let mut data = Data::new(scale);
        for segment in &layer.path.segments {
            data.add(*segment);
        }
        output.write_all(b"<path")?;
        write_paint(layer.color, output)?;
        writeln!(output, " d=\"{}\"/>", data.text)?;
    }
    output.write_all(b"</svg>\n")
}

fn write_paint(color: [u8; 4], output: &mut dyn Write) -> io::Result<()> {
    let [red, green, blue, alpha] = color;
    // Black is what a path is filled with anyway.
    if (red, green, blue) != (0, 0, 0) {
        let is_short = [red, green, blue].iter().all(|part| part >> 4 == part & 15);
        if is_short {
            write!(
                output,
                " fill=\"#{:x}{:x}{:x}\"",
                red & 15,
                green & 15,
                blue & 15
            )?;
        } else {
            write!(output, " fill=\"#{red:02x}{green:02x}{blue:02x}\"")?;
        }
    }
    if alpha < 255 {
        let mut opacity = String::new();
        push_number(&mut opacity, (i64::from(alpha) * 1000 + 127) / 255, 1000);
        write!(output, " fill-opacity=\"{opacity}\"")?;
    }
    Ok(())
}

/// Path data under way. Places are kept as they are written, in whole
/// steps, so that rounding never adds up.
struct Data {
    text: String,
    scale: f64,
    at: (i64, i64),
    start: (i64, i64),
    /// The last curve's second handle, for one that mirrors it.
    handle: Option<(i64, i64)>,
    command: u8,
}

impl Data {
    fn new(scale: f64) -> Data {
        Data {
            text: String::new(),
            scale,
            at: (0, 0),
            start: (0, 0),
            handle: None,
            command: 0,
        }
    }

    fn place(&self, point: Point) -> (i64, i64) {
        let step = |value: f64| (value * self.scale).round() as i64;
        (step(point.x), step(point.y))
    }

    fn add(&mut self, segment: Segment) {
        match segment {
            Segment::Move(point) => {
                let place = self.place(point);
                let from = self.at;
                self.write(
                    b'm',
                    &[place.0 - from.0, place.1 - from.1],
                    &[place.0, place.1],
                );
                self.at = place;
                self.start = place;
                self.handle = None;
                // Pairs after a move are lines.
                self.command = if self.command == b'm' { b'l' } else { b'L' };
            }
            Segment::Line(point) => {
                let place = self.place(point);
                let (across, down) = (place.0 - self.at.0, place.1 - self.at.1);
                self.handle = None;
                if (across, down) == (0, 0) {
                    return;
                }
                if down == 0 {
                    self.write(b'h', &[across], &[place.0]);
                } else if across == 0 {
                    self.write(b'v', &[down], &[place.1]);
                } else {
                    self.write(b'l', &[across, down], &[place.0, place.1]);
                }
                self.at = place;
            }
            Segment::Cubic(first, second, end) => {
                let places = [self.place(first), self.place(second), self.place(end)];
                let from = self.at;
                let mut relative = [0; 6];
                let mut absolute = [0; 6];
                for (index, place) in places.iter().enumerate() {
                    relative[2 * index] = place.0 - from.0;
                    relative[2 * index + 1] = place.1 - from.1;
                    absolute[2 * index] = place.0;
                    absolute[2 * index + 1] = place.1;
                }
                let mirrored = self
                    .handle
                    .map(|handle| (2 * from.0 - handle.0, 2 * from.1 - handle.1));
                let is_mirrored = mirrored.is_some_and(|mirrored| {
                    mirrored.0.abs_diff(places[0].0) <= 1 && mirrored.1.abs_diff(places[0].1) <= 1
                });
                if is_mirrored {
                    self.write(b's', &relative[2..], &absolute[2..]);
                } else {
                    self.write(b'c', &relative, &absolute);
                }
                self.handle = Some(places[1]);
                self.at = places[2];
            }
            // Tracing makes none; the same curve as a cubic.
            Segment::Quad(control, end) => {
                let (across, down) = self.at;
                let from = Point::new(across as f64 / self.scale, down as f64 / self.scale);
                let first = from.lerp(control, 2.0 / 3.0);
                let second = end.lerp(control, 2.0 / 3.0);
                self.add(Segment::Cubic(first, second, end));
            }
            Segment::Close => {
                self.text.push('z');
                self.command = 0;
                self.handle = None;
                self.at = self.start;
            }
        }
    }

    /// Writes a command by the shorter of its two forms.
    fn write(&mut self, command: u8, relative: &[i64], absolute: &[i64]) {
        let upper = command.to_ascii_uppercase();
        let from_here = self.form(command, relative);
        let from_origin = self.form(upper, absolute);
        // A path starts from the origin either way.
        let is_shorter = from_origin.len() < from_here.len();
        let (form, command) = if is_shorter {
            (from_origin, upper)
        } else {
            (from_here, command)
        };
        self.text.push_str(&form);
        self.command = command;
    }

    fn form(&self, command: u8, numbers: &[i64]) -> String {
        let mut form = String::with_capacity(40);
        let is_repeat = command == self.command;
        if !is_repeat {
            form.push(char::from(command));
        }
        let mut has_point = false;
        let last_has_point = || {
            let tail = self.text.rfind(|letter: char| !letter.is_ascii_digit());
            tail.is_some_and(|at| self.text.as_bytes()[at] == b'.')
        };
        for (index, number) in numbers.iter().enumerate() {
            let before = form.len();
            push_number(&mut form, *number, self.scale as i64);
            let is_first = index == 0 && !is_repeat;
            let starts = form.as_bytes()[before];
            let after_point = if index == 0 {
                last_has_point()
            } else {
                has_point
            };
            // A sign, or a second point, begins a number by itself.
            let is_apart = starts == b'-' || (starts == b'.' && after_point);
            if !is_first && !is_apart {
                form.insert(before, ' ');
            }
            has_point = form[before..].contains('.');
        }
        form
    }
}

/// `value` steps of one `scale`th, without zeros that say nothing.
fn push_number(text: &mut String, value: i64, scale: i64) {
    if value < 0 {
        text.push('-');
    }
    let value = value.abs();
    let (whole, mut part) = (value / scale, value % scale);
    if whole > 0 || part == 0 {
        text.push_str(&whole.to_string());
    }
    if part == 0 {
        return;
    }
    text.push('.');
    let mut step = scale / 10;
    while part > 0 {
        let digit = (part / step) as u8;
        text.push(char::from(b'0' + digit));
        part %= step;
        step = (step / 10).max(1);
    }
}
