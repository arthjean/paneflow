use std::sync::OnceLock;

use anyhow::{Context, Result, bail, ensure};

use super::ShaderDraw;

const PIXEL_SHADER: &[u8] = include_bytes!("shaders/pixel.dxbc");
const TEMP_COUNT: usize = 12;
const OUTPUT: usize = 19;
type Vector = [u32; 4];
type Registers = [Vector; OUTPUT + 1];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    And,
    Div,
    Dot2,
    Dot3,
    Else,
    EndIf,
    Eq,
    Exp2,
    Fract,
    FloatToInt,
    GreaterEqual,
    IntAdd,
    If,
    IntMax,
    IntNeg,
    IntToFloat,
    Less,
    Mad,
    Min,
    Max,
    Move,
    Select,
    Mul,
    NotEqual,
    Or,
    Return,
    Floor,
    Sqrt,
    SinCos,
    UIntDivide,
}

impl Op {
    fn decode(value: u32) -> Result<Self> {
        Ok(match value {
            0 => Self::Add,
            1 => Self::And,
            14 => Self::Div,
            15 => Self::Dot2,
            16 => Self::Dot3,
            18 => Self::Else,
            21 => Self::EndIf,
            24 => Self::Eq,
            25 => Self::Exp2,
            26 => Self::Fract,
            27 => Self::FloatToInt,
            29 => Self::GreaterEqual,
            30 => Self::IntAdd,
            31 => Self::If,
            36 => Self::IntMax,
            40 => Self::IntNeg,
            43 => Self::IntToFloat,
            49 => Self::Less,
            50 => Self::Mad,
            51 => Self::Min,
            52 => Self::Max,
            54 => Self::Move,
            55 => Self::Select,
            56 => Self::Mul,
            57 => Self::NotEqual,
            60 => Self::Or,
            62 => Self::Return,
            65 => Self::Floor,
            75 => Self::Sqrt,
            77 => Self::SinCos,
            78 => Self::UIntDivide,
            _ => bail!("unsupported pixel shader instruction {value}"),
        })
    }

    fn integer(self) -> bool {
        matches!(
            self,
            Self::And
                | Self::Or
                | Self::IntAdd
                | Self::IntMax
                | Self::IntNeg
                | Self::IntToFloat
                | Self::UIntDivide
        )
    }
}

#[derive(Clone, Copy)]
enum Source {
    Register(usize),
    Literal(Vector),
    Constant(usize, Option<(usize, usize)>),
    Null,
}

#[derive(Clone, Copy)]
struct Operand {
    source: Source,
    mask: u32,
    lanes: [usize; 4],
    modifier: u32,
}

impl Operand {
    const NULL: Self = Self {
        source: Source::Null,
        mask: 0,
        lanes: [0; 4],
        modifier: 0,
    };

    fn decode(words: &mut &[u32]) -> Result<Self> {
        let token = word(words)?;
        let modifier = if token >> 31 != 0 {
            let extended = word(words)?;
            ensure!(extended & 0x3f == 1 && extended >> 31 == 0);
            (extended >> 6) & 0xff
        } else {
            0
        };
        let components = token & 3;
        let mask = (token >> 4) & 15;
        let lanes = match (components, (token >> 2) & 3) {
            (1, _) => [0; 4],
            (2, 1) => std::array::from_fn(|lane| ((token >> (4 + 2 * lane)) & 3) as usize),
            (2, 2) => [((token >> 4) & 3) as usize; 4],
            _ => [0, 1, 2, 3],
        };
        let dimensions = (token >> 20) & 3;
        let index_encoding = (token >> 22) & 7;
        let bank = (token >> 12) & 255;
        let source = match (bank, dimensions, index_encoding) {
            (0..=2, 1, 0) => {
                let index = word(words)? as usize;
                let index = match bank {
                    0 if index < TEMP_COUNT => index,
                    1 if index < 7 => TEMP_COUNT + index,
                    2 if index == 0 => OUTPUT,
                    _ => bail!("invalid pixel shader register {bank}:{index}"),
                };
                Source::Register(index)
            }
            (4, 0, _) if components == 1 => Source::Literal([word(words)?; 4]),
            (4, 0, _) if components == 2 => {
                Source::Literal([word(words)?, word(words)?, word(words)?, word(words)?])
            }
            (9, 1, 0 | 2 | 3) => {
                let index = if index_encoding == 2 {
                    0
                } else {
                    word(words)? as usize
                };
                let relative = if index_encoding != 0 {
                    let term = Self::decode(words)?;
                    let Source::Register(register) = term.source else {
                        bail!("invalid relative pixel shader register");
                    };
                    Some((register, term.lanes[0]))
                } else {
                    None
                };
                Source::Constant(index, relative)
            }
            (13, 0, _) => Source::Null,
            _ => bail!("unsupported pixel shader operand {token:#x}"),
        };
        Ok(Self {
            source,
            mask,
            lanes,
            modifier,
        })
    }

    fn read(self, registers: &Registers, constants: &[Vector], integer: bool) -> Vector {
        let value = match self.source {
            Source::Register(index) => registers[index],
            Source::Literal(value) => value,
            Source::Constant(index, relative) => {
                let offset = relative.map_or(0, |(register, lane)| registers[register][lane]);
                constants
                    .get(index.wrapping_add(offset as usize))
                    .copied()
                    .unwrap_or_default()
            }
            Source::Null => [0; 4],
        };
        self.lanes.map(|lane| {
            let mut word = value[lane];
            if integer {
                if self.modifier & 2 != 0 {
                    word = (word as i32).wrapping_abs() as u32;
                }
                if self.modifier & 1 != 0 {
                    word = word.wrapping_neg();
                }
            } else {
                if self.modifier & 2 != 0 {
                    word &= 0x7fff_ffff;
                }
                if self.modifier & 1 != 0 {
                    word ^= 0x8000_0000;
                }
            }
            word
        })
    }

    fn write(self, registers: &mut Registers, value: Vector, clamp_to_unit: bool) {
        if let Source::Register(index) = self.source {
            for (lane, word) in value.into_iter().enumerate() {
                if self.mask & (1 << lane) != 0 {
                    registers[index][lane] = if clamp_to_unit {
                        saturate(f32::from_bits(word)).to_bits()
                    } else {
                        word
                    };
                }
            }
        }
    }
}

struct Instruction {
    op: Op,
    operands: [Operand; 4],
    saturate: bool,
    jump: usize,
}

struct Program {
    instructions: Vec<Instruction>,
    constants: Vec<Vector>,
}

fn word(words: &mut &[u32]) -> Result<u32> {
    let (value, rest) = words
        .split_first()
        .context("truncated pixel shader record")?;
    *words = rest;
    Ok(*value)
}

fn section(blob: &[u8], name: &[u8; 4]) -> Result<Vec<u32>> {
    let read = |offset| {
        blob.get(offset..offset + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_le_bytes)
            .context("truncated shader container")
    };
    ensure!(blob.starts_with(b"DXBC"));
    for index in 0..read(28)? as usize {
        let offset = read(32 + index * 4)? as usize;
        if blob.get(offset..offset + 4) == Some(name) {
            let length = read(offset + 4)? as usize;
            let body = blob
                .get(offset + 8..offset + 8 + length)
                .context("truncated shader")?;
            let (words, rest) = body.as_chunks::<4>();
            ensure!(rest.is_empty());
            return Ok(words.iter().copied().map(u32::from_le_bytes).collect());
        }
    }
    bail!("missing pixel shader instruction section")
}

impl Program {
    fn decode(blob: &[u8]) -> Result<Self> {
        let words = section(blob, b"SHEX")?;
        ensure!(words.starts_with(&[0x50, words.len() as u32]));
        let mut words = &words[2..];
        let mut instructions: Vec<Instruction> = Vec::new();
        let mut constants = Vec::new();
        let mut branches = Vec::new();
        while let Some(&token) = words.first() {
            let opcode = token & 0x7ff;
            let length = if opcode == 53 {
                *words
                    .get(1)
                    .context("missing shader constant buffer length")? as usize
            } else {
                ((token >> 24) & 127) as usize
            };
            ensure!(length > 0 && length <= words.len());
            let (record, rest) = words.split_at(length);
            words = rest;
            match opcode {
                53 => {
                    ensure!(token >> 11 == 3 && length >= 2 && (length - 2).is_multiple_of(4));
                    constants.extend_from_slice(record[2..].as_chunks::<4>().0);
                    continue;
                }
                98 | 101 | 104 | 106 => continue,
                _ => {}
            }
            ensure!(token >> 31 == 0);
            let op = Op::decode(opcode)?;
            let mut operands = [Operand::NULL; 4];
            let mut input = &record[1..];
            for operand in &mut operands {
                if input.is_empty() {
                    break;
                }
                *operand = Operand::decode(&mut input)?;
            }
            ensure!(input.is_empty());
            let index = instructions.len();
            match op {
                Op::If => {
                    ensure!(token & (1 << 18) != 0);
                    branches.push(index);
                }
                Op::Else | Op::EndIf => {
                    let branch = branches.pop().context("unbalanced pixel shader branch")?;
                    instructions[branch].jump = index + 1;
                    if op == Op::Else {
                        branches.push(index);
                    }
                }
                _ => {}
            }
            instructions.push(Instruction {
                op,
                operands,
                saturate: token & (1 << 13) != 0,
                jump: 0,
            });
        }
        ensure!(branches.is_empty());
        Ok(Self {
            instructions,
            constants,
        })
    }

    fn pixel(&self, mut registers: Registers) -> Vector {
        let mut ip = 0;
        while let Some(instruction) = self.instructions.get(ip) {
            let op = instruction.op;
            let [dst, a, b, c] = instruction.operands;
            let read = |operand: Operand| operand.read(&registers, &self.constants, op.integer());
            ip += 1;
            match op {
                Op::If => {
                    if read(dst)[0] == 0 {
                        ip = instruction.jump;
                    }
                }
                Op::Else => ip = instruction.jump,
                Op::EndIf => {}
                Op::Return => break,
                Op::SinCos => {
                    let pairs = read(b).map(|value| f32::from_bits(value).sin_cos());
                    dst.write(&mut registers, pairs.map(|(sin, _)| sin.to_bits()), false);
                    a.write(&mut registers, pairs.map(|(_, cos)| cos.to_bits()), false);
                }
                Op::UIntDivide => {
                    let (numerator, denominator) = (read(b), read(c));
                    let quotient = std::array::from_fn(|i| {
                        numerator[i].checked_div(denominator[i]).unwrap_or(u32::MAX)
                    });
                    let remainder = std::array::from_fn(|i| {
                        numerator[i].checked_rem(denominator[i]).unwrap_or(u32::MAX)
                    });
                    dst.write(&mut registers, quotient, false);
                    a.write(&mut registers, remainder, false);
                }
                _ => {
                    let (a, b, c) = (read(a), read(b), read(c));
                    let result = if matches!(op, Op::Dot2 | Op::Dot3) {
                        let xy = f32::from_bits(a[0]) * f32::from_bits(b[0])
                            + f32::from_bits(a[1]) * f32::from_bits(b[1]);
                        let dot = if op == Op::Dot3 {
                            xy + f32::from_bits(a[2]) * f32::from_bits(b[2])
                        } else {
                            xy
                        };
                        [dot.to_bits(); 4]
                    } else {
                        std::array::from_fn(|i| lane(op, a[i], b[i], c[i]))
                    };
                    dst.write(&mut registers, result, instruction.saturate);
                }
            }
        }
        registers[OUTPUT]
    }
}

fn lane(op: Op, a: u32, b: u32, c: u32) -> u32 {
    let fa = f32::from_bits(a);
    let fb = f32::from_bits(b);
    let mask = |condition: bool| if condition { u32::MAX } else { 0 };
    match op {
        Op::Add => (fa + fb).to_bits(),
        Op::And => a & b,
        Op::Div => (fa / fb).to_bits(),
        Op::Eq => mask(fa == fb),
        Op::Exp2 => fa.exp2().to_bits(),
        Op::Fract => (fa - fa.floor()).to_bits(),
        Op::FloatToInt => (fa as i32) as u32,
        Op::GreaterEqual => mask(fa >= fb),
        Op::IntAdd => a.wrapping_add(b),
        Op::IntMax => (a as i32).max(b as i32) as u32,
        Op::IntNeg => a.wrapping_neg(),
        Op::IntToFloat => (a as i32 as f32).to_bits(),
        Op::Less => mask(fa < fb),
        Op::Mad => fa.mul_add(fb, f32::from_bits(c)).to_bits(),
        Op::Min => fa.min(fb).to_bits(),
        Op::Max => fa.max(fb).to_bits(),
        Op::Move => a,
        Op::Select => {
            if a != 0 {
                b
            } else {
                c
            }
        }
        Op::Mul => (fa * fb).to_bits(),
        Op::NotEqual => mask(fa != fb),
        Op::Or => a | b,
        Op::Floor => fa.floor().to_bits(),
        Op::Sqrt => fa.sqrt().to_bits(),
        _ => unreachable!(),
    }
}

fn saturate(value: f32) -> f32 {
    if value.is_nan() {
        0.
    } else {
        value.clamp(0., 1.)
    }
}

pub(super) fn render(draw: &ShaderDraw) -> Result<Vec<u8>> {
    static PROGRAM: OnceLock<Result<Program, String>> = OnceLock::new();
    let program = PROGRAM
        .get_or_init(|| Program::decode(PIXEL_SHADER).map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let [width, height] = draw.size;
    let [left, top, right, bottom] = draw.instance[0];
    let mut inputs = [[0; 4]; OUTPUT + 1];
    for (register, value) in [1, 2, 3, 4, 6].into_iter().zip(&draw.instance[1..]) {
        inputs[TEMP_COUNT + register] = value.map(f32::to_bits);
    }
    inputs[TEMP_COUNT + 5] = [draw.viewport[0].to_bits(), draw.viewport[1].to_bits(), 0, 0];
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    let byte = |word| (255. * saturate(f32::from_bits(word))).round_ties_even() as u8;
    for row in 0..height {
        let y = (draw.origin[1] + row) as f32 + 0.5;
        for column in 0..width {
            let x = (draw.origin[0] + column) as f32 + 0.5;
            if x < left || x >= right || y < top || y >= bottom {
                pixels.extend_from_slice(&[0; 4]);
                continue;
            }
            inputs[TEMP_COUNT] = [x.to_bits(), y.to_bits(), 0, 0];
            let [r, g, b, a] = program.pixel(inputs).map(byte);
            pixels.extend_from_slice(&[b, g, r, a]);
        }
    }
    Ok(pixels)
}
