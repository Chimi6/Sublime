//! PDF functions: sampled (type 0), exponential (2), stitched (3) and
//! PostScript calculators (4), from inputs to outputs. They tint
//! Separation colours, run gradients, and curve masks.

use crate::io::pdf::document::Document;
use crate::io::pdf::object::{Dictionary, Object, Parser};

/// The deepest functions are stitched of functions.
const DEPTH: usize = 8;
/// The most outputs a function gives, and the most samples one keeps.
const OUTPUTS: usize = 32;
const SAMPLES: usize = 1 << 22;
/// The most operators a calculator has.
const OPERATORS: usize = 100_000;

pub struct Function {
    domain: Vec<[f64; 2]>,
    range: Vec<[f64; 2]>,
    kind: Kind,
}

enum Kind {
    Sampled {
        size: Vec<usize>,
        encode: Vec<[f64; 2]>,
        decode: Vec<[f64; 2]>,
        /// Every sample from 0 to 1, output by output within a point.
        samples: Vec<f32>,
        outputs: usize,
    },
    Exponential {
        from: Vec<f64>,
        to: Vec<f64>,
        exponent: f64,
    },
    Stitched {
        functions: Vec<Function>,
        bounds: Vec<f64>,
        encode: Vec<[f64; 2]>,
    },
    Calculator(Vec<Step>),
    Identity,
}

pub fn numbers(document: &Document<'_>, object: Option<&Object>) -> Vec<f64> {
    let Some(Ok(object)) = object.map(|object| document.resolve(object)) else {
        return Vec::new();
    };
    let Some(items) = object.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .take(1 << 16)
        .filter_map(|item| match item {
            Object::Reference(..) => document.resolve(item).ok()?.as_number(),
            other => other.as_number(),
        })
        .collect()
}

fn pairs(numbers: &[f64]) -> Vec<[f64; 2]> {
    numbers
        .chunks_exact(2)
        .map(|pair| [pair[0], pair[1]])
        .collect()
}

fn between(value: f64, from: [f64; 2], to: [f64; 2]) -> f64 {
    let span = from[1] - from[0];
    if span == 0.0 {
        return to[0];
    }
    to[0] + (value - from[0]) * (to[1] - to[0]) / span
}

fn clamp(value: f64, limits: [f64; 2]) -> f64 {
    let value = if value.is_nan() { limits[0] } else { value };
    value.min(limits[1]).max(limits[0])
}

impl Function {
    pub fn read(document: &Document<'_>, object: &Object) -> Option<Function> {
        Function::at_depth(document, object, 0)
    }

    fn at_depth(document: &Document<'_>, object: &Object, depth: usize) -> Option<Function> {
        if depth > DEPTH {
            return None;
        }
        let resolved = document.resolve(object).ok()?;
        if resolved.as_name() == Some(b"Identity") {
            return Some(Function {
                domain: Vec::new(),
                range: Vec::new(),
                kind: Kind::Identity,
            });
        }
        let dictionary = resolved.as_dictionary()?;
        let list = |key: &[u8]| numbers(document, dictionary.get(key));
        let domain = pairs(&list(b"Domain"));
        let range = pairs(&list(b"Range"));
        if range.len() > OUTPUTS {
            return None;
        }
        let kind = match dictionary
            .get(b"FunctionType")
            .and_then(Object::as_integer)?
        {
            0 => sampled(document, object, dictionary, &domain, &range)?,
            2 => {
                let from = list(b"C0");
                let to = list(b"C1");
                let from = if from.is_empty() { vec![0.0] } else { from };
                let to = if to.is_empty() { vec![1.0] } else { to };
                if from.len() > OUTPUTS || from.len() != to.len() {
                    return None;
                }
                Kind::Exponential {
                    from,
                    to,
                    exponent: dictionary
                        .get(b"N")
                        .and_then(|value| document.resolve(value).ok())
                        .and_then(|value| value.as_number())
                        .unwrap_or(1.0),
                }
            }
            3 => {
                let parts = document.resolve(dictionary.get(b"Functions")?).ok()?;
                let functions: Option<Vec<Function>> = parts
                    .as_array()?
                    .iter()
                    .take(4096)
                    .map(|part| Function::at_depth(document, part, depth + 1))
                    .collect();
                let functions = functions.filter(|functions| !functions.is_empty())?;
                let bounds = list(b"Bounds");
                let mut encode = pairs(&list(b"Encode"));
                encode.resize(functions.len(), [0.0, 1.0]);
                if bounds.len() + 1 < functions.len() {
                    return None;
                }
                Kind::Stitched {
                    functions,
                    bounds,
                    encode,
                }
            }
            4 => {
                let (_, program) = document.stream_data(object).ok()?;
                let mut parser = Parser::new(&program, 0);
                let mut left = OPERATORS;
                parser.skip();
                if parser.bytes.get(parser.at) != Some(&b'{') {
                    return None;
                }
                parser.at += 1;
                Kind::Calculator(block(&mut parser, &mut left, 0)?)
            }
            _ => return None,
        };
        Some(Function {
            domain,
            range,
            kind,
        })
    }

    /// How many outputs the function gives, when it says.
    pub fn outputs(&self) -> usize {
        match &self.kind {
            Kind::Sampled { outputs, .. } => *outputs,
            Kind::Exponential { from, .. } => from.len(),
            Kind::Stitched { functions, .. } => functions[0].outputs(),
            Kind::Calculator(_) => self.range.len(),
            Kind::Identity => 1,
        }
    }

    /// Appends the outputs for `inputs` to `out`.
    pub fn run(&self, inputs: &[f64], out: &mut Vec<f64>) {
        let start = out.len();
        let mut held = [0.0; OUTPUTS];
        let count = inputs.len().min(OUTPUTS);
        for (index, (slot, input)) in held.iter_mut().zip(inputs).enumerate() {
            *slot = match self.domain.get(index) {
                Some(limits) => clamp(*input, *limits),
                None => *input,
            };
        }
        let inputs = &held[..count];
        let first = inputs.first().copied().unwrap_or(0.0);
        match &self.kind {
            Kind::Identity => out.extend_from_slice(inputs),
            Kind::Exponential { from, to, exponent } => {
                let power = if *exponent == 1.0 {
                    first
                } else {
                    first.powf(*exponent)
                };
                let mix = from.iter().zip(to);
                out.extend(mix.map(|(from, to)| from + power * (to - from)));
            }
            Kind::Stitched {
                functions,
                bounds,
                encode,
            } => {
                let last = functions.len() - 1;
                let at = bounds
                    .iter()
                    .take(last)
                    .position(|bound| first < *bound)
                    .unwrap_or(last);
                let domain = self.domain.first().copied().unwrap_or([0.0, 1.0]);
                let low = if at == 0 { domain[0] } else { bounds[at - 1] };
                let high = if at == last { domain[1] } else { bounds[at] };
                let input = between(first, [low, high], encode[at]);
                functions[at].run(&[input], out);
            }
            Kind::Sampled {
                size,
                encode,
                decode,
                samples,
                outputs,
            } => interpolate(
                inputs,
                &self.domain,
                size,
                encode,
                decode,
                samples,
                *outputs,
                out,
            ),
            Kind::Calculator(steps) => {
                let mut stack: Vec<f64> = inputs.to_vec();
                let mut left = 10 * OPERATORS;
                run_steps(steps, &mut stack, &mut left);
                let wanted = self.range.len();
                let from = stack.len().saturating_sub(wanted);
                out.extend_from_slice(&stack[from..]);
                out.resize(start + wanted, 0.0);
            }
        }
        for (value, limits) in out[start..].iter_mut().zip(&self.range) {
            *value = clamp(*value, *limits);
        }
    }
}

fn sampled(
    document: &Document<'_>,
    object: &Object,
    dictionary: &Dictionary,
    domain: &[[f64; 2]],
    range: &[[f64; 2]],
) -> Option<Kind> {
    let list = |key: &[u8]| numbers(document, dictionary.get(key));
    let size: Vec<usize> = list(b"Size")
        .iter()
        .map(|side| side.clamp(1.0, 65536.0) as usize)
        .collect();
    let bits = dictionary.get(b"BitsPerSample")?.as_integer()?;
    let outputs = range.len();
    if size.is_empty() || size.len() != domain.len() || size.len() > 8 || outputs == 0 {
        return None;
    }
    if !matches!(bits, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
        return None;
    }
    let bits = bits as usize;
    let count = size
        .iter()
        .try_fold(outputs, |total, side| total.checked_mul(*side))
        .filter(|count| *count <= SAMPLES)?;
    let (_, data) = document.stream_data(object).ok()?;
    let most = ((1u64 << bits) - 1) as f64;
    let mut samples = Vec::with_capacity(count);
    let mut at = 0usize;
    for _ in 0..count {
        let mut value = 0u64;
        for _ in 0..bits {
            let byte = data.get(at / 8).copied().unwrap_or(0);
            value = value << 1 | u64::from(byte >> (7 - at % 8) & 1);
            at += 1;
        }
        samples.push((value as f64 / most) as f32);
    }
    let mut encode = pairs(&list(b"Encode"));
    for index in encode.len()..size.len() {
        encode.push([0.0, (size[index] - 1) as f64]);
    }
    let mut decode = pairs(&list(b"Decode"));
    for limits in range.iter().skip(decode.len()) {
        decode.push(*limits);
    }
    Some(Kind::Sampled {
        size,
        encode,
        decode,
        samples,
        outputs,
    })
}

#[allow(clippy::too_many_arguments)]
fn interpolate(
    inputs: &[f64],
    domain: &[[f64; 2]],
    size: &[usize],
    encode: &[[f64; 2]],
    decode: &[[f64; 2]],
    samples: &[f32],
    outputs: usize,
    out: &mut Vec<f64>,
) {
    let sides = size.len();
    let mut low = [0usize; 8];
    let mut along = [0.0f64; 8];
    for side in 0..sides {
        let input = inputs.get(side).copied().unwrap_or(0.0);
        let last = (size[side] - 1) as f64;
        let place = clamp(between(input, domain[side], encode[side]), [0.0, last]);
        low[side] = (place.floor() as usize).min(size[side] - 1);
        along[side] = place - low[side] as f64;
    }
    let start = out.len();
    out.resize(start + outputs, 0.0);
    // Every corner of the cell the point is in, weighed by nearness.
    for corner in 0..1usize << sides {
        let (mut weight, mut index, mut step) = (1.0, 0, 1);
        for side in 0..sides {
            let is_high = corner >> side & 1 == 1;
            weight *= if is_high {
                along[side]
            } else {
                1.0 - along[side]
            };
            index += step * (low[side] + usize::from(is_high)).min(size[side] - 1);
            step *= size[side];
        }
        if weight == 0.0 {
            continue;
        }
        for (output, total) in out[start..].iter_mut().enumerate() {
            *total += weight * f64::from(samples[index * outputs + output]);
        }
    }
    for (value, limits) in out[start..].iter_mut().zip(decode) {
        *value = limits[0] + *value * (limits[1] - limits[0]);
    }
}

enum Step {
    Number(f64),
    Operator(Operator),
    /// `if`: run when the top of the stack is not zero.
    If(Vec<Step>),
    IfElse(Vec<Step>, Vec<Step>),
}

#[derive(Clone, Copy)]
enum Operator {
    Abs,
    Add,
    And,
    Atan,
    Bitshift,
    Ceiling,
    Copy,
    Cos,
    Cvi,
    Cvr,
    Div,
    Dup,
    Eq,
    Exch,
    Exp,
    Floor,
    Ge,
    Gt,
    Idiv,
    Index,
    Le,
    Ln,
    Log,
    Lt,
    Mod,
    Mul,
    Ne,
    Neg,
    Not,
    Or,
    Pop,
    Roll,
    Round,
    Sin,
    Sqrt,
    Sub,
    Truncate,
    Xor,
}

/// A calculator's steps up to the brace that closes them.
fn block(parser: &mut Parser<'_>, left: &mut usize, depth: usize) -> Option<Vec<Step>> {
    if depth > 32 {
        return None;
    }
    let mut steps = Vec::new();
    let mut held: Vec<Vec<Step>> = Vec::new();
    loop {
        *left = left.checked_sub(1)?;
        parser.skip();
        match *parser.bytes.get(parser.at)? {
            b'{' => {
                parser.at += 1;
                held.push(block(parser, left, depth + 1)?);
                continue;
            }
            b'}' => {
                parser.at += 1;
                return Some(steps);
            }
            _ => {}
        }
        let rest = &parser.bytes[parser.at..];
        let end = rest
            .iter()
            .position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'{' | b'}' | b'%'))
            .unwrap_or(rest.len());
        let word = std::str::from_utf8(&rest[..end]).ok()?;
        parser.at += end;
        if let Ok(number) = word.parse::<f64>() {
            steps.push(Step::Number(number));
            continue;
        }
        let operator = match word {
            "if" => {
                steps.push(Step::If(held.pop()?));
                continue;
            }
            "ifelse" => {
                let otherwise = held.pop()?;
                steps.push(Step::IfElse(held.pop()?, otherwise));
                continue;
            }
            "true" => {
                steps.push(Step::Number(1.0));
                continue;
            }
            "false" => {
                steps.push(Step::Number(0.0));
                continue;
            }
            "abs" => Operator::Abs,
            "add" => Operator::Add,
            "and" => Operator::And,
            "atan" => Operator::Atan,
            "bitshift" => Operator::Bitshift,
            "ceiling" => Operator::Ceiling,
            "copy" => Operator::Copy,
            "cos" => Operator::Cos,
            "cvi" => Operator::Cvi,
            "cvr" => Operator::Cvr,
            "div" => Operator::Div,
            "dup" => Operator::Dup,
            "eq" => Operator::Eq,
            "exch" => Operator::Exch,
            "exp" => Operator::Exp,
            "floor" => Operator::Floor,
            "ge" => Operator::Ge,
            "gt" => Operator::Gt,
            "idiv" => Operator::Idiv,
            "index" => Operator::Index,
            "le" => Operator::Le,
            "ln" => Operator::Ln,
            "log" => Operator::Log,
            "lt" => Operator::Lt,
            "mod" => Operator::Mod,
            "mul" => Operator::Mul,
            "ne" => Operator::Ne,
            "neg" => Operator::Neg,
            "not" => Operator::Not,
            "or" => Operator::Or,
            "pop" => Operator::Pop,
            "roll" => Operator::Roll,
            "round" => Operator::Round,
            "sin" => Operator::Sin,
            "sqrt" => Operator::Sqrt,
            "sub" => Operator::Sub,
            "truncate" => Operator::Truncate,
            "xor" => Operator::Xor,
            _ => return None,
        };
        steps.push(Step::Operator(operator));
    }
}

fn run_steps(steps: &[Step], stack: &mut Vec<f64>, left: &mut usize) {
    for step in steps {
        if *left == 0 || stack.len() > 256 {
            return;
        }
        *left -= 1;
        match step {
            Step::Number(number) => stack.push(*number),
            Step::If(then) => {
                if stack.pop().unwrap_or(0.0) != 0.0 {
                    run_steps(then, stack, left);
                }
            }
            Step::IfElse(then, otherwise) => {
                let is_true = stack.pop().unwrap_or(0.0) != 0.0;
                run_steps(if is_true { then } else { otherwise }, stack, left);
            }
            Step::Operator(operator) => apply(*operator, stack),
        }
    }
}

fn apply(operator: Operator, stack: &mut Vec<f64>) {
    let mut pop = || stack.pop().unwrap_or(0.0);
    let truth = |is_true: bool| f64::from(u8::from(is_true));
    let one = match operator {
        Operator::Abs => pop().abs(),
        Operator::Ceiling => pop().ceil(),
        Operator::Cos => pop().to_radians().cos(),
        Operator::Cvi | Operator::Truncate => pop().trunc(),
        Operator::Cvr => pop(),
        Operator::Floor => pop().floor(),
        Operator::Ln => pop().ln(),
        Operator::Log => pop().log10(),
        Operator::Neg => -pop(),
        Operator::Not => truth(pop() == 0.0),
        Operator::Round => (pop() + 0.5).floor(),
        Operator::Sin => pop().to_radians().sin(),
        Operator::Sqrt => pop().max(0.0).sqrt(),
        Operator::Pop => {
            pop();
            return;
        }
        Operator::Dup => {
            let top = pop();
            stack.push(top);
            top
        }
        Operator::Exch => {
            let (top, below) = (pop(), pop());
            stack.push(top);
            below
        }
        Operator::Index => {
            let back = pop();
            let at = stack.len().checked_sub(1 + back.max(0.0) as usize);
            at.map_or(0.0, |at| stack[at])
        }
        Operator::Copy => {
            let count = (pop().max(0.0) as usize).min(stack.len()).min(256);
            stack.extend_from_within(stack.len() - count..);
            return;
        }
        Operator::Roll => {
            let turns = pop() as i64;
            let count = (pop().max(0.0) as usize).min(stack.len());
            if count > 0 {
                let from = stack.len() - count;
                stack[from..].rotate_right(turns.rem_euclid(count as i64) as usize);
            }
            return;
        }
        _ => {
            let (second, first) = (pop(), pop());
            let (left, right) = (first as i64, second as i64);
            match operator {
                Operator::Add => first + second,
                Operator::Sub => first - second,
                Operator::Mul => first * second,
                Operator::Div if second == 0.0 => 0.0,
                Operator::Div => first / second,
                Operator::Idiv => left.checked_div(right).unwrap_or(0) as f64,
                Operator::Mod => left.checked_rem(right).unwrap_or(0) as f64,
                Operator::Exp => first.powf(second),
                Operator::Atan => first.atan2(second).to_degrees().rem_euclid(360.0),
                Operator::And => (left & right) as f64,
                Operator::Or => (left | right) as f64,
                Operator::Xor => (left ^ right) as f64,
                Operator::Bitshift if right >= 0 => {
                    left.checked_shl(right as u32).unwrap_or(0) as f64
                }
                Operator::Bitshift => (left >> right.unsigned_abs().min(63)) as f64,
                Operator::Eq => truth(first == second),
                Operator::Ne => truth(first != second),
                Operator::Gt => truth(first > second),
                Operator::Ge => truth(first >= second),
                Operator::Lt => truth(first < second),
                Operator::Le => truth(first <= second),
                _ => 0.0,
            }
        }
    };
    stack.push(if one.is_finite() { one } else { 0.0 });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calculate(program: &str, inputs: &[f64]) -> Vec<f64> {
        let mut parser = Parser::new(program.as_bytes(), 1);
        let steps = block(&mut parser, &mut 1000, 0).unwrap();
        let mut stack = inputs.to_vec();
        run_steps(&steps, &mut stack, &mut 1000);
        stack
    }

    #[test]
    fn a_calculator_runs_its_operators() {
        assert_eq!(calculate("{ 2 mul exch 1 sub }", &[3.0, 4.0]), [8.0, 2.0]);
        assert_eq!(
            calculate("{ dup 0.5 gt { pop 1 } { pop 0 } ifelse }", &[0.7]),
            [1.0]
        );
        assert_eq!(calculate("{ 1 2 3 3 1 roll }", &[]), [3.0, 1.0, 2.0]);
        assert_eq!(calculate("{ 1 index }", &[5.0, 6.0]), [5.0, 6.0, 5.0]);
    }

    #[test]
    fn a_sampled_function_mixes_its_neighbours() {
        let mut out = Vec::new();
        interpolate(
            &[0.25],
            &[[0.0, 1.0]],
            &[3],
            &[[0.0, 2.0]],
            &[[0.0, 1.0]],
            &[0.0, 1.0, 0.0],
            1,
            &mut out,
        );
        assert_eq!(out, [0.5]);
    }
}
