// Media for Sublime in the browser: the push muxer and the planned stream
// copy, shared by `sublime.js` and `sublime-threads.js` (which hand this
// file a `backend`: the module's media exports, called directly or through
// the conversion worker). Neither ever holds the media: a muxer keeps a
// file's index and passes the chunks on, and a copy is planned from the
// source's index and carried out with `Blob` slices, or, for a container
// without an index (Matroska, WebM, Ogg, MPEG-TS), made by reading the
// source through a few megabytes at a time.

const STATUS = ["converted", "failed", "converted-with-loss", "no-path", "unknown-format"];
const NO_PATH = 3;
const NEED = 5;

// The least bytes of a frame that a copy read through takes as a slice of
// the source instead of copying it (`sliceBytes`). Every slice is a `Blob`
// of its own to the browser, and every byte not in one is copied into the
// new file's `Blob`: at 4 KB the pictures of a film are slices (36,000 of
// them, 98% of a gigabyte at 6.5 Mb/s; 74,000 and half of one at 1 Mb/s)
// and its sound goes through the module, a few megabytes at a time.
const SLICE_LEAST = 4 << 10;

/** The bytes of whatever holds them, as a view. */
function view(data, what) {
  if (data instanceof Uint8Array) {
    return data;
  }
  if (ArrayBuffer.isView(data)) {
    return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  }
  if (data instanceof ArrayBuffer || (typeof SharedArrayBuffer !== "undefined" && data instanceof SharedArrayBuffer)) {
    return new Uint8Array(data);
  }
  throw new TypeError(`${what} must be a typed array, a DataView, or an ArrayBuffer`);
}

/** `key=value` lines from an object, skipping what is not set. */
function lines(fields) {
  return Object.entries(fields)
    .filter(([, value]) => value !== undefined && value !== null && value !== false)
    .map(([key, value]) => `${key}=${value === true ? "true" : String(value).replace(/[\r\n]+/g, " ")}`)
    .join("\n");
}

/**
 * Options this file reads itself, each under the name it reads it by:
 * `"expected-duration"` is `expectedDuration`. (What goes to the module
 * goes as it was given: the module takes either spelling of a name.)
 */
function named(options) {
  return Object.fromEntries(Object.entries(options).map(([key, value]) => [
    key.replace(/-([a-z])/g, (_, letter) => letter.toUpperCase()), value,
  ]));
}

/**
 * `named`, with only the names in `known` let through: a name this
 * version does not know is refused rather than passed over, so that a
 * page asking for something newer hears of it. One whose value is
 * `undefined` was not given.
 */
function checked(options, known, what) {
  const given = named(options ?? {});
  for (const [key, value] of Object.entries(given)) {
    if (value !== undefined && !known.includes(key)) {
      throw new TypeError(`${what} has no option "${key}" (it takes ${known.join(", ")})`);
    }
  }
  return given;
}

const MUXER_OPTIONS = [
  "layout", "faststart", "fragmented", "reserve", "expectedDuration", "fragmentDuration", "tags", "onData",
  "video", "audio", "tracks", "subtitles", "chapters", "cover",
];
const SUBTITLE_OPTIONS = ["codec", "language", "name", "default", "forced", "cues"];
const SUBTITLE_FILE_OPTIONS = ["file", "bytes", "language", "name", "default", "forced"];

/** Each of a copy's `subtitles` with its options checked, or why it is none. */
function subtitleFiles(files) {
  if (!Array.isArray(files)) {
    throw new TypeError("subtitles is an array of subtitle files: { file, bytes, language, name, default, forced } each");
  }
  return files.map((given, at) => {
    const what = `subtitles[${at}]`;
    if (given === null || typeof given !== "object") {
      throw new TypeError(`${what} is not { file, bytes, language, name, default, forced }`);
    }
    const checkedFile = checked(given, SUBTITLE_FILE_OPTIONS, what);
    const file = checkedFile.file ?? checkedFile.bytes?.name;
    if (typeof file !== "string" || file === "") {
      throw new TypeError(`${what} has no file: its name, such as "film.en.srt", says what it is`);
    }
    if (checkedFile.bytes === undefined || checkedFile.bytes === null) {
      throw new TypeError(`${what} (${file}) has no bytes`);
    }
    return { ...checkedFile, file };
  });
}

function base64(bytes) {
  if (typeof bytes.toBase64 === "function") {
    return bytes.toBase64();
  }
  let text = "";
  for (let at = 0; at < bytes.length; at += 0x8000) {
    text += String.fromCharCode.apply(null, bytes.subarray(at, at + 0x8000));
  }
  return btoa(text);
}

/**
 * The option lines that put `files`, a copy's `subtitles` option, into
 * the file written (`Sublime.convert`, `Sublime.remux`): "" for none.
 */
export function subtitleLines(files) {
  if (files === undefined || files === null) {
    return "";
  }
  return subtitleFiles(files).map(({ file, bytes, language, name, default: shown, forced }, at) => {
    if (typeof Blob !== "undefined" && bytes instanceof Blob) {
      throw new TypeError(`subtitles[${at}] (${file}) is a Blob, which only remux reads: give convert its bytes (await blob.arrayBuffer())`);
    }
    const held = typeof bytes === "string" ? new TextEncoder().encode(bytes) : view(bytes, `subtitles[${at}] (${file})`);
    return lines({
      subtitles: file,
      "subtitles-language": language,
      "subtitles-name": name,
      "subtitles-default": Boolean(shown),
      "subtitles-forced": Boolean(forced),
      "subtitles-bytes": base64(held),
    });
  }).join("\n");
}

/** `files` with those that are a `Blob` (a `File`) read. */
async function readSubtitles(files) {
  if (files === undefined || files === null) {
    return files;
  }
  return Promise.all(subtitleFiles(files).map(async (file) => (
    typeof Blob !== "undefined" && file.bytes instanceof Blob
      ? { ...file, bytes: new Uint8Array(await file.bytes.arrayBuffer()) }
      : file
  )));
}
const CUE_OPTIONS = ["startUs", "endUs", "text", "markup", "id", "settings"];
const TRACK_OPTIONS = [
  "timescale", "language", "name", "rotation", "encoderDelay", "padding", "colorSpace", "hdr", "pixelAspect", "sampleEntry",
];
const DESCRIPTION_OPTIONS = ["colorSpace", "hdr", "pixelAspect"];
const COPY_OPTIONS = ["atTicks", "dtsAtTicks"];
/** A chunk's `meta`: its own, and what WebCodecs hands an output callback beside a chunk. */
const CHUNK_OPTIONS = ["timestamp", "duration", "type", "key", "dts", "description", "decoderConfig", "svc", "alphaSideData"];
const SAMPLE_ENTRIES = { h264: ["avc1", "avc3"], hevc: ["hvc1", "hev1"] };

/** `next` of a value, now or when it arrives: the unthreaded module answers at once, the threaded one by message. */
function chain(value, next) {
  return value instanceof Promise ? value.then(next) : next(value);
}

// WebCodecs' names for colours (`VideoColorSpaceInit`) as the H.273 code
// points a `colr` box and Matroska's Colour hold.
const PRIMARIES = { bt709: 1, bt470bg: 5, smpte170m: 6, bt2020: 9, smpte432: 12 };
const TRANSFERS = { bt709: 1, smpte170m: 6, linear: 8, "iec61966-2-1": 13, pq: 16, hlg: 18 };
const MATRICES = { rgb: 0, bt709: 1, bt470bg: 5, smpte170m: 6, "bt2020-ncl": 9 };

/** A colour space (WebCodecs' names, or H.273 numbers) as `p,t,m,f`, or nothing when it says nothing. */
function colourLine(space) {
  if (!space) {
    return undefined;
  }
  const code = (value, names) => {
    if (typeof value === "number" && Number.isInteger(value) && value >= 0 && value < 256) {
      return value;
    }
    return names[value] ?? 2;
  };
  const codes = [code(space.primaries, PRIMARIES), code(space.transfer, TRANSFERS), code(space.matrix, MATRICES)];
  if (codes.every((value) => value === 2) && space.fullRange == null) {
    return undefined;
  }
  return `${codes.join(",")},${space.fullRange ? 1 : 0}`;
}

/** High dynamic range metadata as `openDemuxer` gives a track's `hdr`, as the module's `mastering` and `light` lines. */
function hdrLines(hdr) {
  if (!hdr) {
    return {};
  }
  const { masteringDisplay, maxCll, maxFall } = hdr;
  if (masteringDisplay != null && masteringDisplay.length !== 10) {
    throw new TypeError("hdr.masteringDisplay is ten numbers: x and y of red, green, blue and white, then the brightest and darkest light");
  }
  return {
    mastering: masteringDisplay != null ? Array.from(masteringDisplay).join(",") : undefined,
    light: maxCll != null || maxFall != null ? `${maxCll ?? 0},${maxFall ?? 0}` : undefined,
  };
}

/** The pixel aspect ratio as `h:v`: given (`{ num, den }` or `[h, v]`), or from a display aspect; nothing when square. */
function pixelAspectLine(config, given) {
  let horizontal;
  let vertical;
  if (Array.isArray(given)) {
    [horizontal, vertical] = given;
  } else if (given && typeof given === "object") {
    horizontal = given.num ?? given.horizontal;
    vertical = given.den ?? given.vertical;
  } else if (config.displayAspectWidth && config.displayAspectHeight && config.codedWidth && config.codedHeight) {
    horizontal = config.displayAspectWidth * config.codedHeight;
    vertical = config.displayAspectHeight * config.codedWidth;
  } else {
    return undefined;
  }
  if (!(Number.isInteger(horizontal) && Number.isInteger(vertical) && horizontal > 0 && vertical > 0)) {
    throw new Error("a pixel aspect is two whole numbers above zero");
  }
  const divisor = (left, right) => (right === 0 ? left : divisor(right, left % right));
  const common = divisor(horizontal, vertical);
  horizontal /= common;
  vertical /= common;
  if (horizontal === vertical) {
    return undefined;
  }
  if (horizontal > 0xFFFFFFFF || vertical > 0xFFFFFFFF) {
    throw new Error("a pixel aspect does not fit in 32 bits");
  }
  return `${horizontal}:${vertical}`;
}

// The NAL units H.264 and HEVC streams are made of, by the names the
// helpers below take: where a unit's type is in its header, and the types
// that are not the picture itself.
const AVC = { name: "h264", kind: (unit) => unit[0] & 31, delimiter: 9, information: [6], sets: [7, 8, 13, 15] };
const HEVC = { name: "hevc", kind: (unit) => (unit[0] >> 1) & 63, delimiter: 35, information: [39, 40], sets: [32, 33, 34] };

/** The model's name of a codec string's codec (`avc1.64001f` is `h264`): what a demuxer's track calls it. */
function codecName(codec) {
  const text = String(codec ?? "").trim().toLowerCase();
  if (text === "mp4a.69" || text === "mp4a.6b") {
    return "mp3";
  }
  const names = {
    avc1: "h264", avc3: "h264", hvc1: "hevc", hev1: "hevc", av01: "av1", vp09: "vp9", vp08: "vp8", mp4a: "aac",
    "ac-3": "ac3", "ec-3": "eac3",
  };
  const family = text.split(".")[0];
  return names[family] ?? family;
}

/** The unit types of a codec with NAL units (a codec string, or `h264` and `hevc`), or null for another. */
function unitTypes(codec) {
  return { h264: AVC, hevc: HEVC }[codecName(codec)] ?? null;
}

function needsUnits(codec) {
  const types = unitTypes(codec);
  if (!types) {
    throw new TypeError(`${codec} has no NAL units: H.264 and HEVC have`);
  }
  return types;
}

/** The NAL units of a sample whose lengths take `lengthSize` bytes, as views. Throws when they do not add up. */
function prefixedUnits(sample, lengthSize) {
  const units = [];
  for (let at = 0; at < sample.length;) {
    let length = 0;
    for (let byte = 0; byte < lengthSize; byte += 1) {
      length = length * 256 + (sample[at + byte] ?? NaN);
    }
    const start = at + lengthSize;
    if (!(length > 0 && start + length <= sample.length)) {
      throw new Error("the access unit's NAL lengths do not add up: it is damaged, or in the Annex B form");
    }
    units.push(sample.subarray(start, start + length));
    at = start + length;
  }
  return units;
}

/** NAL units behind lengths of `lengthSize` bytes, end to end. */
function joinPrefixed(units, lengthSize) {
  const bytes = new Uint8Array(units.reduce((sum, unit) => sum + lengthSize + unit.length, 0));
  let at = 0;
  for (const unit of units) {
    if (unit.length >= 2 ** (8 * lengthSize)) {
      throw new Error(`a NAL unit of ${unit.length} bytes does not fit a length of ${lengthSize} bytes`);
    }
    for (let byte = lengthSize - 1, left = unit.length; byte >= 0; byte -= 1) {
      bytes[at + byte] = left & 255;
      left = Math.floor(left / 256);
    }
    bytes.set(unit, at + lengthSize);
    at += lengthSize + unit.length;
  }
  return bytes;
}

function checkedLengthSize(lengthSize) {
  if (![1, 2, 3, 4].includes(lengthSize)) {
    throw new TypeError("lengthSize is 1, 2, 3 or 4");
  }
  return lengthSize;
}

/**
 * An H.264 or HEVC access unit in the Annex B form (NAL units behind start
 * codes, as an encoder set to `annexb` gives it) in the form files hold:
 * each unit behind its length in four bytes. A new Uint8Array.
 */
export function annexBToLengthPrefixed(accessUnit) {
  const bytes = view(accessUnit, "the access unit");
  const units = [];
  let start = -1;
  const close = (end) => {
    // Zeros after a unit are not part of it.
    while (end > start && bytes[end - 1] === 0) {
      end -= 1;
    }
    if (start >= 0 && end > start) {
      units.push(bytes.subarray(start, end));
    }
  };
  for (let at = 0; at + 2 < bytes.length;) {
    if (bytes[at + 2] > 1) {
      at += 3;
    } else if (bytes[at] === 0 && bytes[at + 1] === 0 && bytes[at + 2] === 1) {
      close(at);
      start = at + 3;
      at += 3;
    } else {
      at += 1;
    }
  }
  close(bytes.length);
  if (units.length === 0 && bytes.length > 0) {
    throw new Error("the access unit has no start code: it is not in the Annex B form");
  }
  return joinPrefixed(units, 4);
}

/** The reverse of `annexBToLengthPrefixed`: every NAL unit behind the start code `00 00 00 01`. */
export function lengthPrefixedToAnnexB(accessUnit, { lengthSize = 4 } = {}) {
  const units = prefixedUnits(view(accessUnit, "the access unit"), checkedLengthSize(lengthSize));
  const bytes = new Uint8Array(units.reduce((sum, unit) => sum + 4 + unit.length, 0));
  let at = 0;
  for (const unit of units) {
    bytes[at + 3] = 1;
    bytes.set(unit, at + 4);
    at += 4 + unit.length;
  }
  return bytes;
}

/**
 * The parameter sets a decoder config's `description` (`avcC`, `hvcC`)
 * holds, as NAL units, and the bytes a NAL unit's length takes in the
 * stream's samples: `{ units, lengthSize }`.
 */
export function parameterSets(codec, description) {
  const types = needsUnits(codec);
  const record = view(description, "the description");
  const units = [];
  const damaged = () => new Error(`the ${types.name} description is damaged`);
  const word = (at) => {
    if (at + 2 > record.length) {
      throw damaged();
    }
    return record[at] * 256 + record[at + 1];
  };
  let at;
  const take = (count) => {
    for (let index = 0; index < count; index += 1) {
      const length = word(at);
      if (length === 0 || at + 2 + length > record.length) {
        throw damaged();
      }
      units.push(record.slice(at + 2, at + 2 + length));
      at += 2 + length;
    }
  };
  if (types === AVC) {
    if (record.length < 7) {
      throw damaged();
    }
    at = 6;
    take(record[5] & 31);
    const pictures = record[at];
    at += 1;
    take(pictures);
    return { units, lengthSize: (record[4] & 3) + 1 };
  }
  if (record.length < 23) {
    throw damaged();
  }
  at = 23;
  for (let array = 0; array < record[22]; array += 1) {
    const kind = record[at] & 63;
    const before = units.length;
    const count = word(at + 1);
    at += 3;
    take(count);
    if (!types.sets.includes(kind)) {
      // SEI messages for the whole stream: not parameter sets.
      units.length = before;
    }
  }
  return { units, lengthSize: (record[21] & 3) + 1 };
}

/**
 * Where in an access unit's first bytes parameter sets go: after its
 * delimiter, when it starts with one. `own`: it carries sets already.
 */
function setsPlace(types, head, lengthSize) {
  let at = 0;
  let own = false;
  for (let unit = 0; unit < 2 && at + lengthSize < head.length; unit += 1) {
    const kind = types.kind(head.subarray(at + lengthSize));
    if (kind !== types.delimiter) {
      own = types.sets.includes(kind);
      break;
    }
    let length = 0;
    for (let byte = 0; byte < lengthSize; byte += 1) {
      length = length * 256 + head[at + byte];
    }
    at += lengthSize + length;
  }
  return { at, own };
}

/**
 * A length-prefixed H.264 or HEVC access unit with the parameter sets of
 * `description` (`avcC`, `hvcC`) put in before it (after its delimiter,
 * when it has one), so that decoding can start there whatever sets came
 * before. The lengths are of the size the description says.
 */
export function insertParameterSets(codec, accessUnit, description) {
  const types = needsUnits(codec);
  const bytes = view(accessUnit, "the access unit");
  const { units, lengthSize } = parameterSets(codec, description);
  prefixedUnits(bytes, lengthSize);
  const { at } = setsPlace(types, bytes, lengthSize);
  return joined([bytes.subarray(0, at), joinPrefixed(units, lengthSize), bytes.subarray(at)]);
}

/** Byte arrays end to end, in a new one. */
function joined(parts) {
  const bytes = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let at = 0;
  for (const part of parts) {
    bytes.set(part, at);
    at += part.length;
  }
  return bytes;
}

/**
 * A length-prefixed H.264 or HEVC access unit without the NAL units that
 * are not the picture: SEI messages (`sei`) and access unit delimiters
 * (`aud`), both unless told otherwise, and with `parameterSets: true` its
 * parameter sets.
 */
export function stripUnits(codec, accessUnit, { sei = true, aud = true, parameterSets: sets = false, lengthSize = 4 } = {}) {
  const types = needsUnits(codec);
  const kept = prefixedUnits(view(accessUnit, "the access unit"), checkedLengthSize(lengthSize)).filter((unit) => {
    const kind = types.kind(unit);
    return !((sei && types.information.includes(kind)) || (aud && kind === types.delimiter) || (sets && types.sets.includes(kind)));
  });
  return joinPrefixed(kept, lengthSize);
}

/** The bytes of a NAL unit without its emulation prevention (a 3 after two zeros). */
function unescaped(unit) {
  const bytes = new Uint8Array(unit.length);
  let length = 0;
  let zeros = 0;
  for (const byte of unit) {
    if (zeros >= 2 && byte === 3) {
      zeros = 0;
      continue;
    }
    zeros = byte === 0 ? zeros + 1 : 0;
    bytes[length] = byte;
    length += 1;
  }
  return bytes.subarray(0, length);
}

/** The reverse of `unescaped`. A unit that ends in a zero (CABAC's zero words) gets its last 3 back. */
function escaped(bytes) {
  const unit = new Uint8Array(bytes.length + Math.floor(bytes.length / 2) + 1);
  let length = 0;
  let zeros = 0;
  for (const byte of bytes) {
    if (zeros >= 2 && byte <= 3) {
      unit[length] = 3;
      length += 1;
      zeros = 0;
    }
    unit[length] = byte;
    length += 1;
    zeros = byte === 0 ? zeros + 1 : 0;
  }
  if (zeros > 0) {
    unit[length] = 3;
    length += 1;
  }
  return unit.slice(0, length);
}

/** The Exp-Golomb code (`ue(v)`) at bit `at` of `bytes`: its value and the bit after it. */
function golombAt(bytes, at) {
  const bit = (place) => {
    if (place >= bytes.length * 8) {
      throw new Error("the H.264 unit ends inside its header: it is damaged");
    }
    return (bytes[place >> 3] >> (7 - (place & 7))) & 1;
  };
  let zeros = 0;
  while (bit(at + zeros) === 0) {
    zeros += 1;
    if (zeros > 31) {
      throw new Error("a number in the H.264 unit's header is out of range: it is damaged");
    }
  }
  let value = 0;
  for (let place = 0; place <= zeros; place += 1) {
    value = value * 2 + bit(at + zeros + place);
  }
  return { value: value - 1, end: at + 2 * zeros + 1 };
}

/** The bits of `value` as `ue(v)`. */
function golombBits(value) {
  const binary = (value + 1).toString(2);
  return `${"0".repeat(binary.length - 1)}${binary}`;
}

/** Bits `from` to `to` of `bytes`, as text. */
function bitsOf(bytes, from, to) {
  let text = "";
  for (let at = from; at < to; at += 1) {
    text += (bytes[at >> 3] >> (7 - (at & 7))) & 1;
  }
  return text;
}

/**
 * `bytes` with the bits `from` to `to` replaced by `bits` (text). When
 * that moves what follows by whole bytes they are copied as they are;
 * otherwise (a parameter set) the unit is ended anew: its last 1 and the
 * zeros to the byte's end.
 */
function respelled(bytes, from, to, bits) {
  const start = from >> 3;
  const aligned = (bits.length - (to - from)) % 8 === 0;
  let end = bytes.length * 8;
  if (aligned) {
    end = Math.min(end, (to + 7) >> 3 << 3);
  } else {
    while (end > to && ((bytes[(end - 1) >> 3] >> (7 - ((end - 1) & 7))) & 1) === 0) {
      end -= 1;
    }
  }
  let text = bitsOf(bytes, start * 8, from) + bits + bitsOf(bytes, to, end);
  text = text.padEnd(Math.ceil(text.length / 8) * 8, "0");
  const middle = Uint8Array.from({ length: text.length / 8 }, (_, index) => parseInt(text.slice(index * 8, index * 8 + 8), 2));
  return joined([bytes.subarray(0, start), middle, aligned ? bytes.subarray(end >> 3) : new Uint8Array(0)]);
}

/** The ids an H.264 parameter set gives and refers to, and where they lie. */
function setIds(unit) {
  const bytes = unescaped(unit);
  const kind = AVC.kind(unit);
  // A sequence set's id follows its profile, constraints and level.
  const from = kind === 7 ? 32 : 8;
  const own = golombAt(bytes, from);
  if (own.value > (kind === 7 ? 31 : 255)) {
    throw new Error("an H.264 parameter set's id is out of range: it is damaged");
  }
  const sequence = kind === 8 ? golombAt(bytes, own.end) : null;
  return { bytes, from, id: own.value, end: own.end, sequence: sequence?.value ?? null, after: sequence?.end ?? own.end };
}

/** Picture parameter set ids below this are taken by every decoder met; the standard goes to 255. */
const PPS_IDS = 57;

/** Whether an id's code in a slice header can stand for another's with nothing after it changing its place in a byte. */
function keepsStep(id, other) {
  return (golombBits(id).length - golombBits(other).length) % 8 === 0;
}

/**
 * A free picture parameter set id for one that was `id`: `id` itself when
 * it is free, else the lowest whose code in a slice header is as long, or
 * whole bytes longer or shorter, so that nothing after it changes its
 * place in a byte (CABAC's data starts on one).
 */
function freePictureId(id, taken) {
  for (const candidate of [id, ...Array(PPS_IDS).keys()]) {
    if (!taken.has(candidate) && keepsStep(candidate, id)) {
      return candidate;
    }
  }
  throw new Error(`no free picture parameter set id below ${PPS_IDS} keeps the slices of id ${id} in step with their bytes: the streams do not go under one description`);
}

/** An `avcC` as it is, or that of a decoder config; HEVC's is refused by name. */
function avcRecord(given, what) {
  const config = given && !ArrayBuffer.isView(given) && !(given instanceof ArrayBuffer) ? given : null;
  const codec = config ? codecName(config.codec ?? config.codecString) : "h264";
  if (codec !== "h264") {
    throw new Error(`joinDescriptions joins H.264 descriptions, and ${what} is ${codec}`);
  }
  if (config && !config.description) {
    throw new TypeError(`${what} has no description`);
  }
  const record = view(config ? config.description : given, `${what}'s description`);
  const { units, lengthSize } = parameterSets("h264", record);
  const kinds = units.map((unit) => AVC.kind(unit));
  const sequences = units.filter((_, index) => kinds[index] === 7);
  const pictures = units.filter((_, index) => kinds[index] === 8);
  if (sequences.length + pictures.length !== units.length || sequences.length === 0 || pictures.length === 0) {
    throw new Error(`${what}'s description does not hold an H.264 stream's parameter sets alone`);
  }
  // Chroma format, bit depths and sequence set extensions, after the sets.
  const rest = record.slice(6 + units.reduce((sum, unit) => sum + 2 + unit.length, 0) + 1);
  if (rest.length >= 4 && rest[3] > 0) {
    throw new Error(`${what} has sequence parameter set extensions (an alpha channel): they are not joined`);
  }
  return { record, sequences, pictures, lengthSize, rest: rest.subarray(0, 4) };
}

/** The profile that holds two records' streams: each of these holds those before it, Baseline when it is the constrained one. */
function sharedProfile(own, other) {
  const [profile, second] = [own[1], other[1]];
  if (profile === second) {
    return profile;
  }
  const nested = [66, 77, 100, 110, 122];
  const places = [own, other].map((record) => (record[1] === 66 && !(record[2] & 0x40) ? -1 : nested.indexOf(record[1])));
  if (places.includes(-1)) {
    throw new Error(`the source's profile is ${profile} and the encoder's ${second}: neither holds the other, and one description has one profile`);
  }
  return nested[Math.max(...places)];
}

/**
 * One `avcC` for two H.264 streams in one track: `source`'s parameter sets
 * as they are, and `encoder`'s beside them under ids `source` does not
 * use (one the source has already, but for its id, is not put in twice). Each is a description or a decoder config. Returns `{ codec,
 * description, ppsIds, lengthSize, encoderLengthSize }`: `codec` is the
 * string for the description, `ppsIds` maps each of the
 * encoder's picture parameter set ids to its new one, for `renumberPps`,
 * which its access units all have to go through; the source's stay as they
 * are. Refused by name: other codecs, profiles neither of which
 * holds the other, another chroma format or bit depth, and more sets than there are ids.
 */
export function joinDescriptions(source, encoder) {
  const [own, other] = [avcRecord(source, "the source"), avcRecord(encoder, "the encoder")];
  const profile = sharedProfile(own.record, other.record);
  // Not stated below High: 4:2:0 in eight bits.
  const [shape, otherShape] = [own, other].map(({ rest }) => (rest.length >= 4 ? rest : Uint8Array.of(0xFD, 0xF8, 0xF8, 0)));
  if (!sameBytes(shape, otherShape)) {
    throw new Error("the source's chroma format or bit depth is not the encoder's: one description has one of each");
  }
  const sequences = [...own.sequences];
  const takenSequences = new Map(own.sequences.map((unit) => [setIds(unit).id, unit]));
  const sequenceIds = new Map();
  for (const unit of other.sequences) {
    const { bytes, from, id, end } = setIds(unit);
    const moved = (number) => (number === id ? unit : escaped(respelled(bytes, from, end, golombBits(number))));
    const held = [id, ...takenSequences.keys()].find((number) => takenSequences.has(number) && sameBytes(takenSequences.get(number), moved(number)));
    if (held !== undefined) {
      sequenceIds.set(id, held);
      continue;
    }
    const free = [id, ...Array(32).keys()].find((candidate) => !takenSequences.has(candidate));
    // The record counts them in five bits.
    if (free === undefined || sequences.length >= 31) {
      throw new Error("the two streams have more than 31 sequence parameter sets: they do not go under one description");
    }
    sequenceIds.set(id, free);
    takenSequences.set(free, moved(free));
    sequences.push(moved(free));
  }
  const pictures = [...own.pictures];
  const takenPictures = new Map(own.pictures.map((unit) => [setIds(unit).id, unit]));
  const ppsIds = new Map();
  for (const unit of other.pictures) {
    const { bytes, from, id, sequence, after } = setIds(unit);
    if (!sequenceIds.has(sequence)) {
      throw new Error(`the encoder's picture parameter set ${id} refers to a sequence parameter set (${sequence}) its description does not hold`);
    }
    const spelled = (number) => {
      const moves = number !== id || sequenceIds.get(sequence) !== sequence;
      return moves ? escaped(respelled(bytes, from, after, golombBits(number) + golombBits(sequenceIds.get(sequence)))) : unit;
    };
    const held = [id, ...takenPictures.keys()].find((number) => (
      takenPictures.has(number) && keepsStep(number, id) && sameBytes(takenPictures.get(number), spelled(number))
    ));
    if (held !== undefined) {
      ppsIds.set(id, held);
      continue;
    }
    const free = freePictureId(id, takenPictures);
    const moved = spelled(free);
    ppsIds.set(id, free);
    takenPictures.set(free, moved);
    pictures.push(moved);
  }
  const listed = (units) => units.flatMap((unit) => {
    if (unit.length > 0xFFFF) {
      throw new Error("a parameter set does not fit a description");
    }
    return [Uint8Array.of(unit.length >> 8, unit.length & 255), unit];
  });
  const constraints = own.record[2] & other.record[2];
  const level = Math.max(own.record[3], other.record[3]);
  const description = joined([
    // The constraints both keep, the higher level, the source's lengths.
    Uint8Array.of(1, profile, constraints, level, 0xFC | (own.lengthSize - 1), 0xE0 | sequences.length),
    ...listed(sequences),
    Uint8Array.of(pictures.length),
    ...listed(pictures),
    profile >= 100 ? shape : new Uint8Array(0),
  ]);
  const codec = `avc1.${[profile, constraints, level].map((byte) => byte.toString(16).padStart(2, "0")).join("")}`;
  return { codec, description, ppsIds, lengthSize: own.lengthSize, encoderLengthSize: other.lengthSize };
}

/** Whether an SEI unit holds a buffering period message, which names a sequence parameter set by its id. */
function buffers(unit) {
  const bytes = unescaped(unit);
  for (let at = 1; at + 1 < bytes.length && bytes[at] !== 0x80;) {
    const number = () => {
      let value = 0;
      while (bytes[at] === 255) {
        value += 255;
        at += 1;
      }
      value += bytes[at] ?? 0;
      at += 1;
      return value;
    };
    const type = number();
    const size = number();
    if (type === 0) {
      return true;
    }
    at += size;
  }
  return false;
}

/**
 * A length-prefixed H.264 access unit of the encoder given to
 * `joinDescriptions`, for the description made there: each slice names its
 * picture parameter set by the id `ppsIds` gives. Only that number changes
 * (`joinDescriptions` chose it so that all after it stays where it was in
 * its byte), and the emulation prevention is done again. Parameter sets in
 * the access unit are left out (the description has them, and theirs would
 * take the source's ids), and so are buffering period messages, which name
 * a sequence set by its old id. `lengthSize` is the encoder's
 * (`encoderLengthSize`), `to` the description's (`lengthSize`).
 */
export function renumberPps(accessUnit, ppsIds, { lengthSize = 4, to = lengthSize } = {}) {
  const ids = ppsIds instanceof Map ? ppsIds : new Map(Object.entries(ppsIds).map(([from, id]) => [Number(from), id]));
  const units = [];
  for (const unit of prefixedUnits(view(accessUnit, "the access unit"), checkedLengthSize(lengthSize))) {
    const kind = AVC.kind(unit);
    if (AVC.sets.includes(kind) || (kind === 6 && buffers(unit))) {
      continue;
    }
    if (kind === 14 || kind === 20 || kind === 21) {
      throw new Error("the access unit is of a scalable or multiview H.264 stream: its slices are not renumbered");
    }
    if (![1, 2, 5, 19].includes(kind)) {
      units.push(unit);
      continue;
    }
    const bytes = unescaped(unit);
    // First macroblock, slice type, then the id.
    const from = golombAt(bytes, golombAt(bytes, 8).end).end;
    const { value, end } = golombAt(bytes, from);
    const id = ids.get(value);
    if (id === undefined) {
      throw new Error(`a slice refers to picture parameter set ${value}, which the encoder's description does not hold`);
    }
    if (!keepsStep(id, value)) {
      throw new Error(`picture parameter set id ${id} for ${value} would move the slice's data within its bytes: take the ids joinDescriptions gives`);
    }
    units.push(id === value ? unit : escaped(respelled(bytes, from, end, golombBits(id))));
  }
  return joinPrefixed(units, checkedLengthSize(to));
}

/** A colour description in words: names where WebCodecs has them, H.273's numbers otherwise. */
function colourWords(colour) {
  if (!colour || (colour.primaries === 2 && colour.transfer === 2 && colour.matrix === 2 && !colour.fullRange)) {
    return "not stated";
  }
  const name = (code, names) => Object.keys(names).find((key) => names[key] === code) ?? (code === 2 ? "not stated" : `code ${code}`);
  const parts = [name(colour.primaries, PRIMARIES), name(colour.transfer, TRANSFERS), name(colour.matrix, MATRICES)];
  return `${parts.every((part) => part === parts[0]) ? parts[0] : parts.join("/")}, ${colour.fullRange ? "full" : "limited"} range`;
}

/**
 * Whether the pictures of two streams can follow one another in one
 * track, from what `parseVideoConfig` says of each. `same` when what a
 * player sets up once agrees: codec, profile, bit depth, chroma, size,
 * pixel aspect, colour and interlacing; `differences` names each that
 * does not, in words (`"size: 1920x1080 and 1280x720"`; the word before
 * the colon is fixed). `notes` names what differs and is no obstacle,
 * because each stretch brings its own parameter sets: the level,
 * reference frames, the entropy coder and the like. What a description
 * does not state (a VP9 or AV1 stream's size) is not compared.
 */
export function compatible(first, second) {
  const compare = (fields) => fields.flatMap(([name, words]) => {
    const [left, right] = [words(first), words(second)];
    return left === null || right === null || left === right ? [] : [`${name}: ${left} and ${right}`];
  });
  const plain = (key) => (config) => (config[key] === null || config[key] === undefined ? null : String(config[key]));
  const differences = compare([
    ["codec", plain("codec")],
    ["profile", plain("profile")],
    ["bit depth", plain("bitDepth")],
    ["chroma", plain("chroma")],
    ["size", (config) => (config.width && config.height ? `${config.width}x${config.height}` : null)],
    ["pixel aspect", (config) => (config.pixelAspect ? config.pixelAspect.join(":") : null)],
    ["colour", (config) => colourWords(config.colour)],
    ["scan", (config) => (config.interlaced ? "interlaced" : "progressive")],
  ]);
  const notes = compare([
    ["level", plain("level")],
    ["reference frames", plain("refFrames")],
    ["reordered frames", plain("reorderFrames")],
    ["entropy coder", plain("entropy")],
    ["picture order", plain("pocType")],
    ["length size", plain("lengthSize")],
  ]);
  return { same: differences.length === 0, differences, notes };
}

/** What a video decoder config says of its stream; see `Sublime.parseVideoConfig`. */
export function parseVideoConfig(backend, codec, description) {
  const bytes = description ? view(description, "the description").slice() : new Uint8Array(0);
  return chain(backend.videoConfig(String(codec), bytes), (answer) => {
    if (answer.code !== 0) {
      throw new Error(answer.message);
    }
    return JSON.parse(answer.message);
  });
}

/** The `description` a stream's first key frame implies; see `Sublime.videoDescription`. */
export function videoDescription(backend, codec, keyFrame) {
  return chain(backend.videoDescription(String(codec), view(keyFrame, "the key frame").slice()), (answer) => {
    if (answer.code !== 0) {
      throw new Error(answer.message);
    }
    return answer.bytes;
  });
}

/** Whether two byte arrays hold the same. */
function sameBytes(left, right) {
  return left.length === right.length && left.every((byte, index) => byte === right[index]);
}

/**
 * Whether description `held` has all the parameter sets of `other`, each
 * as it is there (`joinDescriptions` made it of both): samples coded as
 * the one decode with the other.
 */
function holdsSets(codec, held, other) {
  if (!unitTypes(codec) || held.length === 0) {
    return false;
  }
  const [all, some] = [parameterSets(codec, held), parameterSets(codec, other)];
  return some.units.length > 0 && all.lengthSize === some.lengthSize && some.units.every((unit) => all.units.some((own) => sameBytes(own, unit)));
}

/** Whether a copied sound's configuration is the track's own, as far as a decoder goes. */
function sameSound(codec, own, other) {
  if (own.length === 0 || other.length === 0) {
    return true;
  }
  if (codec === "opus") {
    // The channels and how they are mapped, not the pre-skip or the gain.
    return own[9] === other[9] && own[18] === other[18];
  }
  // An AudioSpecificConfig may end by saying there is no band replication.
  const core = (bytes) => (codec === "aac" && sameBytes(bytes.slice(-3), Uint8Array.of(0x56, 0xE5, 0x00)) ? bytes.slice(0, -3) : bytes);
  return sameBytes(core(own), core(other));
}

/** A muxer's chapters, `{ atUs, title }` each, as the module's option lines. */
function chapterLines(chapters) {
  return (chapters ?? []).map(({ atUs, title = "" }) => {
    if (!(Number.isFinite(atUs) && atUs >= 0)) {
      throw new TypeError("a chapter's atUs is its time in microseconds from the start of the file");
    }
    return `chapter=${Math.round(atUs)} ${String(title).replace(/[\r\n]+/g, " ")}`;
  });
}

/** What two samples of a text track take of the index: their sizes, times and places. */
const CUE_INDEX_BYTES = 72;

// Between the fields of a cue, and after each (`wasm/src/text.rs`).
const CUE_FIELD = "\u001f";
const CUE_END = "\u001e";

/** Cues as the module takes them: each `{ startUs, endUs, text }`, or `markup` for `text`, and `id` and `settings`. */
function cueBytes(cues) {
  if (cues === null || cues === undefined || typeof cues[Symbol.iterator] !== "function" || typeof cues === "string") {
    throw new TypeError("cues are an array of { startUs, endUs, text }");
  }
  const clean = (value) => String(value ?? "").replace(/[\u001e\u001f]/g, "");
  const parts = [];
  for (const given of cues) {
    const { startUs, endUs, text, markup, id, settings } = checked(given, CUE_OPTIONS, "a cue");
    if (!Number.isFinite(startUs) || !Number.isFinite(endUs)) {
      throw new TypeError("a cue's startUs and endUs are its times in microseconds from the start of the file");
    }
    if (typeof (markup ?? text) !== "string") {
      throw new TypeError("a cue has text, or markup (WebVTT cue text)");
    }
    const words = markup !== undefined && markup !== null ? ["m", markup] : ["t", text];
    parts.push([startUs, endUs, clean(id), clean(settings), words[0], clean(words[1])].join(CUE_FIELD), CUE_END);
  }
  return new TextEncoder().encode(parts.join(""));
}

/** Cues as the module gives them. */
function cuesFrom(bytes) {
  const records = new TextDecoder().decode(bytes).split(CUE_END);
  records.pop();
  return records.map((record) => {
    const [startUs, endUs, id, settings, text, markup] = record.split(CUE_FIELD);
    return { startUs: Number(startUs), endUs: Number(endUs), text, markup, id, settings };
  });
}

/**
 * The bytes an MP4's index (`moov`) takes, at most, for a file of
 * `videoSamples` and `audioSamples`: what to give `reserve` with
 * `faststart`. The muxer's index is its fixed boxes and, a sample, 4
 * bytes of size; 8 more for each change of duration (`variableFrameRate`)
 * and of composition offset (`reordered`: B-frames); 4 a key frame
 * (`keyframes`, every video sample when not given); and 20 a chunk (a run
 * of adds to one track: `chunks`, every sample when not given, the worst
 * case of tracks that take turns chunk by chunk). `tracks`, `tags`
 * (bytes; a cover's too), `descriptions` (`addDescription`), `chapters`
 * and subtitle `cues` (how many) are counted too. An upper bound, with an eighth
 * to spare.
 */
export function estimateIndexBytes({
  videoSamples = 0, audioSamples = 0, keyframes, chunks, reordered = false, variableFrameRate = false,
  tracks, tags = 0, descriptions = 0, chapters = 0, cues = 0,
} = {}) {
  const count = (value, what) => {
    if (!(Number.isFinite(value) && value >= 0)) {
      throw new TypeError(`${what} must be a count`);
    }
    return Math.ceil(value);
  };
  const video = count(videoSamples, "videoSamples");
  const audio = count(audioSamples, "audioSamples");
  const keys = keyframes === undefined ? video : Math.min(count(keyframes, "keyframes"), video);
  const runs = chunks === undefined ? video + audio : count(chunks, "chunks");
  const trackCount = tracks === undefined ? (video > 0) + (audio > 0) + (cues > 0) : count(tracks, "tracks");
  let bytes = 1024 + count(tags, "tags") + 1024 * Math.max(trackCount, 1);
  bytes += 4 * (video + audio) + 4 * keys + 20 * runs;
  bytes += 8 * video * ((reordered ? 1 : 0) + (variableFrameRate ? 1 : 0));
  // A roll group (AAC), an edit list and a few runs of durations a track.
  bytes += 64 * Math.max(trackCount, 1);
  bytes += 1024 * count(descriptions, "descriptions");
  // A cue is a sample, and so is the gap after it, each a chunk.
  bytes += CUE_INDEX_BYTES * count(cues, "cues");
  // A time and a title in the list, a sample in the text track.
  const named = count(chapters, "chapters");
  bytes += named > 0 ? 1024 + 32 * named + 255 * Math.min(named, 255) : 0;
  return Math.ceil(bytes * 9 / 8);
}

/**
 * The file a muxer without `onData` gathers. Where the engine has
 * resizable ArrayBuffers, one buffer that grows in place, so that
 * finishing the file (the index put in before the media, the patches
 * written over it) needs no second copy of it: an hour's export peaks
 * at the file's size, not twice it. Elsewhere the pieces, joined at the
 * end. Ranges of a source copied into the file (`copy`) are kept as they
 * are, and the file is then a Blob of them and the bytes between.
 */
class Gathered {
  #buffer = null;
  #view = null;
  #length = 0;
  pieces = null;
  /** The ranges copied: `{ at, blob, start, end }`, `at` of the bytes before each. */
  copies = [];

  constructor() {
    // The most the buffer may grow to: address space set aside, not
    // memory taken.
    for (const most of [2 ** 35, 2 ** 33, 2 ** 32, 2 ** 31]) {
      try {
        const buffer = new ArrayBuffer(0, { maxByteLength: most });
        if (buffer.resizable && typeof buffer.resize === "function") {
          this.#buffer = buffer;
          this.#view = new Uint8Array(buffer);
        }
        break;
      } catch {
        // A smaller one.
      }
    }
    if (!this.#buffer) {
      this.pieces = [];
    }
  }

  get growing() {
    return this.#buffer !== null;
  }

  add(bytes) {
    if (!this.#buffer) {
      this.pieces.push(bytes);
      this.#length += bytes.length;
      return;
    }
    this.#reserve(this.#length + bytes.length);
    this.#view.set(bytes, this.#length);
    this.#length += bytes.length;
  }

  /** Bytes `start` to `end` of `blob`, next in the file. */
  copy(blob, start, end) {
    const last = this.copies.at(-1);
    if (last && last.at === this.#length && last.blob === blob && last.end === start) {
      last.end = end;
    } else {
      this.copies.push({ at: this.#length, blob, start, end });
    }
  }

  /**
   * The file with ranges in it, as a Blob: `patches` and `inserted` as
   * `finish` takes them. Both lie before the first range (the file's
   * start is written before any media), where the bytes gathered and the
   * file agree on where they are.
   */
  assemble(patches, inserted, type) {
    const made = this.#buffer ? this.#view.slice(0, this.#length) : joined(this.pieces);
    this.#buffer = null;
    this.#view = null;
    this.pieces = null;
    for (const patch of patches) {
      made.set(patch.bytes, patch.offset);
    }
    const parts = [];
    let from = 0;
    if (inserted) {
      parts.push(made.subarray(0, inserted.offset), inserted.bytes);
      from = inserted.offset;
    }
    for (const { at, blob, start, end } of this.copies) {
      parts.push(made.subarray(from, at), blob.slice(start, end));
      from = at;
    }
    parts.push(made.subarray(from));
    return new Blob(parts, { type });
  }

  #reserve(needed) {
    const buffer = this.#buffer;
    if (needed <= buffer.byteLength) {
      return;
    }
    if (needed > buffer.maxByteLength) {
      throw new Error(`the file passes the ${buffer.maxByteLength} bytes this browser lets one buffer hold: give onData to write it as it comes`);
    }
    // A quarter more each time: few resizes, and little room unused.
    buffer.resize(Math.min(buffer.maxByteLength, Math.max(needed, Math.ceil(buffer.byteLength * 1.25), 1 << 20)));
  }

  /**
   * The file: `patches` written over it where they were written, then
   * `inserted` put in at its offset, what follows moved on. The buffer
   * is handed over (`transferToFixedLength`, no copy where the engine
   * can), so the bytes can go to a Blob.
   */
  finish(patches, inserted) {
    for (const patch of patches) {
      this.#view.set(patch.bytes, patch.offset);
    }
    let length = this.#length;
    if (inserted) {
      const moved = inserted.bytes.length;
      this.#reserve(length + moved);
      this.#view.copyWithin(inserted.offset + moved, inserted.offset, length);
      this.#view.set(inserted.bytes, inserted.offset);
      length += moved;
    }
    const buffer = this.#buffer;
    this.#buffer = null;
    this.#view = null;
    buffer.resize(length);
    if (typeof buffer.transferToFixedLength === "function") {
      return new Uint8Array(buffer.transferToFixedLength());
    }
    return new Uint8Array(buffer).slice();
  }
}

/** The most bytes of chunks held while a track said to come has not shown itself. */
const MOST_QUEUED_BYTES = 64 << 20;

/**
 * A push muxer: encoded chunks in, an MP4, MOV, M4A, WebM or Matroska file
 * out, a piece at a time. Made by `sublime.createMuxer(format, options)`;
 * see there.
 */
export class Muxer {
  /** `estimateIndexBytes`, here too. */
  static estimateIndexBytes(options) {
    return estimateIndexBytes(options);
  }

  #backend;
  #handle = null;
  #takesSizes = true;
  #onData;
  #gathered = null;
  #position = 0;
  #tracks = [];
  #awaited = { video: false, audio: false };
  #named = { video: null, audio: null };
  #queued = [];
  #queuedBytes = 0;
  #layout;
  #format;
  #clustered;
  /** The range being written, for `onData`: runs that go on are one. */
  #range = null;
  #started = false;
  #finished = false;
  #closed = false;
  #batch = [];
  #batchLimit;
  #work = Promise.resolve();
  /** What `finish` says beside the module's warnings. */
  #notes = [];
  #failure = null;
  #asynchronous;

  constructor(backend, format, options = {}) {
    const {
      layout, faststart, fragmented, reserve, expectedDuration, fragmentDuration, tags = {}, onData,
      video, audio, tracks = [], subtitles = [], chapters, cover,
    } = checked(options, MUXER_OPTIONS, "createMuxer");
    const picture = cover ? view(cover.bytes ?? cover, "the cover").slice() : null;
    const marks = chapterLines(chapters);
    this.#backend = backend;
    this.#asynchronous = Boolean(backend.asynchronous);
    this.#batchLimit = this.#asynchronous ? 256 : 1;
    this.#onData = onData ?? null;
    this.#gathered = this.#onData ? null : new Gathered();
    let how = layout ?? (fragmented ? "fragmented" : faststart ? "faststart" : "end");
    if (how === "faststart") {
      // Room for the index has to be left before the media when the
      // file is written as it grows. A muxer that gathers the file
      // itself (no `onData`) leaves none: at `finish` it puts the
      // index, then as long as it is, in before the media.
      how = this.#onData ? "reserve" : "front";
    }
    this.#layout = how;
    // Room for the index: three kilobytes a second covers video at 60
    // frames a second taking turns with its sound, chunk by chunk; four
    // megabytes when no length is given.
    const beside = (picture?.length ?? 0) + marks.reduce((sum, mark) => sum + 4 * mark.length + 64, 0)
      + subtitles.reduce((sum, { cues }) => sum + 2048 + CUE_INDEX_BYTES * (cues?.length ?? 0), 0);
    const room = reserve ?? (expectedDuration || beside > 0
      ? beside + (expectedDuration ? 65536 + Math.ceil(expectedDuration) * 3072 : 4 << 20)
      : undefined);
    const text = [lines({
      format,
      layout: how,
      reserve: how === "reserve" ? room : undefined,
      fragment: fragmentDuration ? Math.round(fragmentDuration * 1000) : undefined,
      ...Object.fromEntries(Object.entries(tags).map(([name, value]) => [`tag.${name}`, value])),
    }), ...marks].join("\n");
    // WebM and Matroska put a header before every chunk inside a
    // cluster: the module takes the bytes and hands back the clusters.
    this.#format = format;
    this.#clustered = format === "webm" || format === "mkv";
    this.#takesSizes = how !== "fragmented" && !this.#clustered;
    this.#step(() => chain(backend.muxOpen(text), (opened) => {
      if (opened.handle < 0) {
        throw new Error(`the muxer was not made: ${opened.message}`);
      }
      this.#handle = opened.handle;
    }));
    if (picture) {
      this.#step(() => chain(backend.muxCover(this.#handle, picture), (answer) => {
        if (answer.code !== 0) {
          throw new Error(`the cover was not taken: ${answer.message}`);
        }
      }));
    }
    for (const [kind, given] of [["video", video], ["audio", audio]]) {
      if (given && typeof given === "object") {
        this.#named[kind] = this.addTrack(given);
      } else if (given) {
        this.#awaited[kind] = true;
      }
    }
    for (const config of tracks) {
      this.addTrack(config);
    }
    for (const config of subtitles) {
      this.addSubtitleTrack(config);
    }
  }

  /**
   * Runs `work`: at once on the unthreaded module (and what it throws is
   * thrown here), after everything before it on the threaded one (a
   * promise). A failure stays: every later call fails with it. From the
   * first promise `onData` returns on, every muxer is as the threaded
   * module's: what is asked next waits for it.
   */
  #step(work) {
    if (!this.#asynchronous) {
      if (this.#failure) {
        throw this.#failure;
      }
      let result;
      try {
        result = work();
      } catch (error) {
        this.#failure = error;
        throw error;
      }
      if (!(result instanceof Promise)) {
        return result;
      }
      this.#asynchronous = true;
      const waited = result.catch((error) => {
        this.#failure = error;
        throw error;
      });
      this.#work = waited.catch(() => {});
      return waited;
    }
    const run = async () => {
      if (this.#failure) {
        throw this.#failure;
      }
      if (this.#closed) {
        throw new Error("the muxer was closed");
      }
      try {
        return await work();
      } catch (error) {
        this.#failure = error;
        throw error;
      }
    };
    const result = this.#work.then(run, run);
    this.#work = result.catch(() => {});
    // A caller that does not await a step still hears of its failure
    // from `finish`; the step's own rejection is not left unhandled.
    result.catch(() => {});
    return result;
  }

  /**
   * Adds a track from a decoder config as WebCodecs emits it (the
   * `decoderConfig` of an encoder's output metadata): `codec`,
   * `description`, and `codedWidth`/`codedHeight` for video or
   * `sampleRate`/`numberOfChannels` for audio. `extra` may give
   * `timescale` (ticks a second for the track's times), `language`
   * (`"eng"`), `name`, and for video `rotation` (0, 90, 180, 270: degrees
   * clockwise a player turns the picture), `encoderDelay` and `padding`
   * (samples of a channel the encoder put before the first and after the
   * last: an edit list leaves them out, so sound starts with picture; for
   * Opus in WebM and Matroska the delay is its pre-skip and CodecDelay;
   * a video track's `encoderDelay` is ignored, with a warning at `finish`),
   * `colorSpace` (the config's own is taken otherwise: a `colr` box, or
   * Colour in WebM and Matroska), `hdr` (a mastering display and light
   * levels, as `openDemuxer` gives a track's) and
   * `pixelAspect` (`{ num, den }`; otherwise from `displayAspectWidth` and
   * `displayAspectHeight`: a `pasp` box). `sampleEntry: "avc3"` (H.264)
   * or `"hev1"` (HEVC) keeps the parameter sets in band: every key chunk
   * is written with the sets of its description before it (an `avc3.*`
   * codec string means the same; `sampleEntry: "avc1"` overrides it), so chunks of
   * several encoders follow one another (`addDescription`, `copySamples`).
   * Returns the track's number, for `addChunk`. Every track is added
   * before the first chunk is written.
   */
  addTrack(config, extra = {}) {
    if (this.#started) {
      throw new Error("tracks are added before the first chunk is written");
    }
    extra = checked(extra, TRACK_OPTIONS, "addTrack");
    const description = config.description ? view(config.description, "the description").slice() : new Uint8Array(0);
    // An `avc3` codec string asks for that entry. HEVC's `hev1` does not:
    // encoders name it whatever they give, and it is written as `hvc1`.
    const sampleEntry = extra.sampleEntry ?? config.sampleEntry
      ?? (/^\s*avc3\b/i.test(config.codec ?? "") ? "avc3" : undefined);
    const entries = SAMPLE_ENTRIES[codecName(config.codec)] ?? [];
    if (sampleEntry !== undefined && sampleEntry !== null && !entries.includes(sampleEntry)) {
      throw new TypeError(`sampleEntry "${sampleEntry}" is not one of ${config.codec}'s (${entries.length > 0 ? entries.join(", ") : "it takes none"})`);
    }
    const inBand = sampleEntry === "avc3" || sampleEntry === "hev1";
    const own = this.#described(config.codec, description, inBand);
    const codec = codecName(config.codec);
    const isVideo = ["h264", "hevc", "av1", "vp9", "vp8"].includes(codec);
    const text = lines({
      codec: config.codec,
      sampleEntry,
      width: config.codedWidth ?? config.width,
      height: config.codedHeight ?? config.height,
      rotation: extra.rotation ?? config.rotation,
      sampleRate: config.sampleRate,
      channels: config.numberOfChannels,
      timescale: extra.timescale,
      language: extra.language,
      name: extra.name,
      encoderDelay: extra.encoderDelay,
      padding: extra.padding,
      colour: colourLine(extra.colorSpace ?? config.colorSpace),
      ...hdrLines(extra.hdr),
      pixelAspect: pixelAspectLine(config, extra.pixelAspect),
    });
    const number = this.#tracks.length;
    const colour = colourLine(extra.colorSpace ?? config.colorSpace);
    // AV1 without a description: the module reads the configuration from
    // the first key chunk's bytes.
    const needsBytes = /^av01/i.test(config.codec ?? "") && description.length === 0;
    this.#tracks.push({
      needsBytes, codec, isVideo, inBand,
      /** What the file says of its colour, for all of it where it has one description. */
      colour,
      /** Ticks a second of the track's times, as the module picks them. */
      timescale: extra.timescale || (isVideo ? 90_000 : codec === "opus" ? 48_000 : config.sampleRate),
      /** What its chunks are coded as: its own description, then those added. */
      descriptions: [own],
      using: 0,
      /** The latest time given, and the latest of a copied sample (microseconds). */
      latest: -Infinity,
      copied: -Infinity,
      /** Whether the track's chunks come with decode times (its first says). */
      decoded: null,
      /** The latest decode time given (microseconds). */
      latestDecode: -Infinity,
      copying: false,
    });
    this.#step(() => chain(this.#backend.muxTrack(this.#handle, text, description), (answer) => {
      if (answer.track < 0) {
        throw new Error(`the track was not added: ${answer.message}`);
      }
    }));
    return number;
  }

  /**
   * Adds a subtitle track, and its `cues` where they are known already
   * (`addCues`). `language` is a code or a tag (`"en"`, `"eng"`,
   * `"pt-BR"`); `name` what a player's menu shows; `default` a track shown
   * unasked, `forced` one shown with subtitles off. `codec` is how MP4 and
   * Matroska hold it: `"text"` (when left out: MP4's and QuickTime's timed
   * text, `tx3g`, and SubRip in Matroska) or `"webvtt"` (`wvtt` in MP4,
   * which few players show and MOV does not hold; it keeps `settings`). WebM
   * holds WebVTT alone. Not in M4A. Returns the track's number, for
   * `addCues`; added before the first chunk, as every track is.
   */
  addSubtitleTrack(options = {}) {
    if (this.#started) {
      throw new Error("tracks are added before the first chunk is written");
    }
    const { codec, language, name, default: shown, forced, cues } = checked(options, SUBTITLE_OPTIONS, "addSubtitleTrack");
    const number = this.#tracks.length;
    this.#tracks.push({ text: true, codec: "text", isVideo: false, inBand: false, descriptions: [{ bytes: new Uint8Array(0) }], using: 0, copying: false });
    const text = lines({ codec, language, name, default: shown, forced });
    this.#step(() => chain(this.#backend.muxSubtitles(this.#handle, text), (answer) => {
      if (answer.track < 0) {
        throw new Error(`the subtitle track was not added: ${answer.message}`);
      }
    }));
    if (cues) {
      this.addCues(number, cues);
    }
    return number;
  }

  /**
   * Adds cues to subtitle track `track`: `{ startUs, endUs, text }` each,
   * on the clock of the chunks' timestamps. `text` is plain (a `<` is a
   * `<`; lines end with `\n`); `markup` in its place is WebVTT cue text, of
   * which bold, italic, underlined and coloured text goes into every file.
   * `settings` (`"line:0 align:start"`) and `id` are WebVTT's.
   *
   * Cues may leave gaps and may overlap (timed text shows one sample at a
   * time, so overlapping cues share samples there). Those of one call may
   * come in any order; none starts before the last of the call before.
   * Give them ahead of the chunks of their time, all at the start if they
   * are known: they are written among the chunks as those come. Cues
   * given later go where the file is then. Any time before `finish`, whose
   * `warnings` say what of them the file does not hold.
   */
  addCues(track, cues) {
    if (this.#finished) {
      throw new Error("the muxer is finished");
    }
    if (!this.#tracks[track]?.text) {
      throw new Error(`track ${track} is no subtitle track: addSubtitleTrack gives its number`);
    }
    const bytes = cueBytes(cues);
    if (bytes.length === 0) {
      return this.#asynchronous ? this.#work : undefined;
    }
    this.#send();
    return this.#step(() => chain(this.#backend.muxCues(this.#handle, track, bytes), (answer) => {
      if (answer.code !== 0) {
        throw new Error(`the cues were not added: ${answer.message}`);
      }
    }));
  }

  /** A description's bytes, and for a track with sets in band the sets and the size of its lengths. */
  #described(codec, bytes, inBand) {
    if (!inBand || !unitTypes(codec) || bytes.length === 0) {
      return { bytes };
    }
    const { units, lengthSize } = parameterSets(codec, bytes);
    return { bytes, lengthSize, sets: joinPrefixed(units, lengthSize) };
  }

  /**
   * Adds a description to video track `track`, for chunks another encoder
   * made than the track's own: a decoder config as `addTrack` takes it,
   * with its `colorSpace`, `extra.hdr` and `extra.pixelAspect`. Returns its index for
   * `addChunk`'s `meta.description`; 0 is the track's own, and a
   * description the track has already gives the index it has. In a track
   * with parameter sets in band (`sampleEntry`) its sets go before its key
   * chunks; otherwise the file has a sample entry for each (MP4 and MOV).
   * At any time before `finish`; before the first piece of a fragmented
   * file, unless the sets are in band.
   */
  addDescription(track, config, extra = {}) {
    extra = checked(extra, DESCRIPTION_OPTIONS, "addDescription");
    if (this.#finished) {
      throw new Error("the muxer is finished");
    }
    const state = this.#tracks[track];
    if (!state) {
      throw new Error(`there is no track ${track}`);
    }
    if (!state.isVideo || codecName(config.codec) !== state.codec) {
      throw new Error(`track ${track} is ${state.codec}: a description of ${codecName(config.codec)} does not go with it`);
    }
    if (!config.description) {
      throw new Error("the config has no description: videoDescription makes one from the first key frame");
    }
    const bytes = view(config.description, "the description").slice();
    const known = state.descriptions.findIndex((held) => sameBytes(held.bytes, bytes) || (!state.inBand && holdsSets(config.codec, held.bytes, bytes)));
    if (known >= 0) {
      return known;
    }
    const described = this.#described(config.codec, bytes, state.inBand);
    if (state.inBand) {
      const { lengthSize } = state.descriptions[0];
      if (described.lengthSize !== lengthSize) {
        throw new Error(`the stream's NAL units have lengths of ${described.lengthSize} bytes and the track's of ${lengthSize}: they do not go in one track with its parameter sets in band`);
      }
    } else if (this.#clustered) {
      throw new Error('a WebM or Matroska track has one configuration: make the track with sampleEntry "avc3" (H.264) or "hev1" (HEVC), so that other parameter sets go into its key frames');
    }
    if (this.#clustered) {
      return state.descriptions.push(described) - 1;
    }
    // In band too the module is told of it: how far the stream reorders.
    const text = lines({
      codec: config.codec,
      width: config.codedWidth ?? config.width,
      height: config.codedHeight ?? config.height,
      colour: colourLine(extra.colorSpace ?? config.colorSpace),
      ...hdrLines(extra.hdr),
      pixelAspect: pixelAspectLine(config, extra.pixelAspect),
    });
    // The chunks before it go first: a fragmented file may be under way.
    this.#send();
    this.#step(() => chain(this.#backend.muxDescription(this.#handle, track, text, bytes), (answer) => {
      if (answer.number < 0) {
        throw new Error(`the description was not added: ${answer.message}`);
      }
    }));
    return state.descriptions.push(described) - 1;
  }

  /**
   * Adds `count` samples of a file opened with `openDemuxer`, from
   * `first` in decode order, to track `track` as they are: nothing is
   * decoded or encoded, and from a `Blob` source their bytes are not read
   * either. The first is shown at `atTicks`, its presentation time (in the
   * track's own ticks: give `addTrack` the source's `timescale` and no time
   * is rounded; otherwise each is rounded once, to the nearest), the rest
   * as far after it as in the source. `dtsAtTicks`, when given, is the
   * first one's decode time, the rest decoded as far after it as in the
   * source: one delay for all the parts of a track, whose other chunks
   * then come with `meta.dts`. A video run starts at a sample
   * flagged 1 (a closed group's key frame) and is made to end where a
   * group does; its description is added to the track as
   * `addDescription` does, or its parameter sets go in band.
   *
   * With `onData` the samples come to it as ranges,
   * `onData({ blob, start, end, position }, position)`, one for each
   * stretch of the source; without it the file `finish` gives is `blob`.
   * A fragmented, WebM or Matroska file, and a source that is not a
   * `Blob`, have the bytes read, a few megabytes at a time.
   *
   * Resolves to `{ endTicks, dtsEndTicks, bytes }`: where the last frame
   * ends, which is where the next stretch starts, the same of the last one
   * decoded (null without decode times), and the bytes copied. Await it
   * before anything else is added to the track, and before `finish`.
   * Without `dtsAtTicks` leave decode times out of the track's other
   * chunks too (`meta.dts`): they are worked out across the joins.
   */
  async copySamples(track, demuxer, sourceTrackId, first, count, options = {}) {
    const { atTicks, dtsAtTicks } = checked(options, COPY_OPTIONS, "copySamples");
    const state = this.#tracks[track];
    if (!state) {
      throw new Error(`there is no track ${track}`);
    }
    if (!Number.isSafeInteger(atTicks)) {
      throw new TypeError("atTicks is the time the first sample is shown at, a whole number of the track's ticks");
    }
    if (dtsAtTicks !== undefined && !Number.isSafeInteger(dtsAtTicks)) {
      throw new TypeError("dtsAtTicks is the time the first sample is decoded at, a whole number of the track's ticks (below zero is taken)");
    }
    if (!Number.isInteger(first) || !Number.isInteger(count) || first < 0 || count < 1) {
      throw new RangeError("first and count must be whole numbers, count at least 1");
    }
    if (state.text) {
      throw new Error(`track ${track} is a subtitle track: addCues(${track}, await demuxer.cues(${sourceTrackId}))`);
    }
    const source = demuxer.tracks.find((each) => each.id === sourceTrackId);
    if (!source) {
      throw new RangeError(`the source has no track ${sourceTrackId}`);
    }
    if (source.codec !== state.codec) {
      throw new Error(`track ${track} is ${state.codec} and the source's is ${source.codec}: samples are copied, not converted`);
    }
    this.#checkFree(state, track);
    if (this.#queued.length > 0 || this.#awaited.video || this.#awaited.audio) {
      throw new Error("a track said to come has not: samples are copied once every track is there");
    }
    state.copying = true;
    try {
      const index = await demuxer.index(sourceTrackId);
      return await this.#copy(track, state, demuxer, source, index, first, count, atTicks, dtsAtTicks);
    } finally {
      state.copying = false;
    }
  }

  #checkFree(state, track) {
    if (this.#finished) {
      throw new Error("the muxer is finished");
    }
    if (state.copying) {
      throw new Error(`samples are being copied into track ${track}: await copySamples first`);
    }
  }

  /**
   * Notes for `finish` where the source's colour is not what the file
   * says of the track the samples go to: one description speaks for all
   * of it. H.264, HEVC and AV1 say their colour themselves, so only a
   * colour that contradicts theirs is noted; VP8 and VP9 may not.
   */
  #checkColour(track, state, source) {
    const own = colourLine(source.colour);
    const silent = state.colour === undefined;
    // A limited range alone says nothing a player would not take.
    if (own === undefined || own === "2,2,2,0" || own === state.colour || (silent && !/^vp[89]$/.test(state.codec))) {
      return;
    }
    const note = `track ${track}: samples were copied whose colour is ${colourWords(source.colour)}, and the track ${silent ? "states none" : "states another"}: give addTrack the source's (colorSpace: source.colour)`;
    if (!this.#notes.includes(note)) {
      this.#notes.push(note);
    }
  }

  async #copy(track, state, demuxer, source, index, first, count, atTicks, dtsAtTicks) {
    const end = first + count;
    if (end > index.count) {
      throw new RangeError(`the source's track has ${index.count} samples, not ${end}`);
    }
    const shown = (sample) => index.dts[sample] + index.ptsOffset[sample];
    const start = shown(first);
    if (state.isVideo && !(index.flags[first] & 1)) {
      throw new Error(`sample ${first} does not start a closed group of pictures (its flags have no 1): copying starts at one that does`);
    }
    for (let sample = first; sample < end; sample += 1) {
      if (index.flags[sample] & 16) {
        throw new Error(`sample ${sample} of the source is damaged`);
      }
      if (shown(sample) < start) {
        throw new Error(`sample ${sample} is shown before sample ${first}: the group is not closed`);
      }
    }
    const { timescale } = state;
    // Every time is worked out from the run's first sample, never from
    // the one before it: each is rounded once, to the nearest tick, so
    // none is off by more than half of one however long the run, and
    // rising times stay rising.
    const scaled = (time) => Math.round(time * timescale / index.timescale);
    const ticks = (time) => atTicks + scaled(time - start);
    const stated = dtsAtTicks !== undefined;
    if (stated && state.decoded === false) {
      throw new Error(`track ${track}'s chunks came without decode times (meta.dts): give dtsAtTicks to every copy and dts to every chunk of a track, or to none`);
    }
    const firstDecoded = stated ? dtsAtTicks : atTicks - scaled(start - index.dts[first]);
    const decodedAt = (time) => firstDecoded + scaled(time - index.dts[first]);
    const withDecode = stated || state.decoded === true;
    if (withDecode) {
      if (firstDecoded * 1e6 / timescale < state.latestDecode - 0.5) {
        throw new Error(`the copy's first sample is decoded at tick ${firstDecoded}, before the track's last one (tick ${Math.round(state.latestDecode * timescale / 1e6)})`);
      }
      let early = 0;
      for (let sample = first; sample < end; sample += 1) {
        early = Math.max(early, decodedAt(index.dts[sample]) - ticks(shown(sample)));
      }
      if (early > 0) {
        throw new Error(`with dtsAtTicks ${firstDecoded} a sample is decoded ${early} ticks after it is shown: give ${firstDecoded - early} or less`);
      }
    }
    const micros = (time) => time * 1e6 / timescale;
    if (micros(atTicks) - state.latest < 1) {
      throw new Error(`the copy starts at ${Math.round(micros(atTicks))} µs and track ${track} already has a chunk at ${Math.round(state.latest)} µs`);
    }
    const types = unitTypes(state.codec);
    let which = 0;
    if (state.isVideo && types && source.description) {
      if (!state.inBand && /^(avc3|hev1)/.test(source.codecString)) {
        throw new Error(`the source keeps parameter sets in its samples (${source.codecString}): make the track with sampleEntry "${types === AVC ? "avc3" : "hev1"}"`);
      }
      which = this.addDescription(track, {
        codec: source.codecString,
        description: source.description,
        codedWidth: source.codedWidth,
        codedHeight: source.codedHeight,
        colorSpace: source.colour,
      }, { hdr: source.hdr, pixelAspect: source.pixelAspect });
    } else if (!state.isVideo && !sameSound(state.codec, state.descriptions[0].bytes, source.description ?? new Uint8Array(0))) {
      throw new Error(`the source's ${state.codec} is set up differently from track ${track}'s (their descriptions differ): it has to be encoded again`);
    }
    if ((state.isVideo && which === 0) || state.inBand) {
      this.#checkColour(track, state, source);
    }
    const described = state.descriptions[which];
    const wantsSets = state.inBand && types !== null;
    const blob = demuxer.source;
    // A sample that is no run of the file (a transport stream's, a
    // Matroska track's stored stripped or deflated) is read.
    const runs = this.#takesSizes && typeof Blob !== "undefined" && blob instanceof Blob
      && index.offset.subarray(first, end).every((offset) => offset >= 0);
    // The last sample of a Matroska file may not say how long it lasts:
    // as long as the one before it that does.
    const lasts = (sample) => {
      let from = sample;
      while (from > 0 && index.duration[from] === 0) {
        from -= 1;
      }
      return index.duration[from];
    };
    let latest = atTicks;
    let endTicks = atTicks;
    let bytes = 0;
    const entry = (sample, pieces) => {
      const time = ticks(shown(sample));
      const after = ticks(shown(sample) + lasts(sample));
      latest = Math.max(latest, time);
      endTicks = Math.max(endTicks, after);
      bytes += index.size[sample];
      return {
        size: pieces.reduce((sum, piece) => sum + (piece instanceof Uint8Array ? piece.length : piece.end - piece.start), 0),
        pieces,
        timestamp: micros(time),
        decode: withDecode ? micros(decodedAt(index.dts[sample])) : NaN,
        duration: micros(after - time),
        key: state.isVideo ? index.flags[sample] & 1 : 1,
        description: which,
      };
    };
    // A sample decoding can start at, open groups' too, gets the sets.
    const starts = (sample) => wantsSets && (index.flags[sample] & 3) !== 0;
    const withSets = (head, whole) => {
      const { at, own } = setsPlace(types, head, described.lengthSize);
      return own ? [whole(0)] : [...(at > 0 ? [whole(0, at)] : []), described.sets, whole(at)];
    };
    for (let next = first; next < end;) {
      const entries = [];
      // An AV1 track without a description is described by its first key
      // sample's bytes, so those are read.
      if (runs && !state.needsBytes) {
        const until = Math.min(end, next + COPY_SAMPLES);
        // Where the sets go is in the first bytes of a key sample.
        const keys = [];
        for (let sample = next; sample < until; sample += 1) {
          if (starts(sample)) {
            keys.push(sample);
          }
        }
        const heads = new Map();
        for (let at = 0; at < keys.length; at += 64) {
          await Promise.all(keys.slice(at, at + 64).map(async (sample) => {
            const offset = index.offset[sample];
            const head = blob.slice(offset, offset + Math.min(COPY_HEAD, index.size[sample]));
            heads.set(sample, new Uint8Array(await head.arrayBuffer()));
          }));
        }
        for (; next < until; next += 1) {
          const offset = index.offset[next];
          const size = index.size[next];
          const whole = (from, to = size) => ({ blob, start: offset + from, end: offset + to });
          const head = heads.get(next);
          entries.push(entry(next, head ? withSets(head, whole) : [whole(0)]));
        }
      } else {
        // Some megabytes of samples at a time.
        let until = next;
        for (let held = 0; until < end && until - next < COPY_SAMPLES && (until === next || held + index.size[until] <= COPY_BYTES); until += 1) {
          held += index.size[until];
        }
        for (const { sample, data } of await demuxer.read(source.id, next, until - next)) {
          const whole = (from, to = data.length) => data.subarray(from, to);
          entries.push(entry(sample, starts(sample) ? withSets(data.subarray(0, COPY_HEAD), whole) : [data]));
        }
        next = until;
      }
      if (this.#finished) {
        throw new Error("the muxer was closed while samples were copied");
      }
      for (const chunk of entries) {
        this.#push(track, state, chunk);
      }
      await this.#send();
    }
    state.latest = Math.max(state.latest, micros(latest));
    state.copied = state.latest;
    const dtsEndTicks = decodedAt(index.dts[end - 1] + lasts(end - 1));
    return { endTicks, dtsEndTicks: withDecode ? dtsEndTicks : null, bytes };
  }

  /**
   * Adds a chunk of track `track`: an `EncodedVideoChunk` or
   * `EncodedAudioChunk` as an encoder's output callback receives it, or
   * its bytes (a typed array or ArrayBuffer) with `meta`
   * `{ timestamp, duration, type }` in the chunk's own terms: microseconds,
   * and `"key"` or `"delta"` (`key: true` is taken too). `meta.dts` is the
   * decode time when frames are reordered (B-frames), and may be below
   * zero. Without it, chunks come in decoding order as an encoder hands
   * them out: a video track's decode times are worked out from the
   * timestamps (B-frames from Firefox's encoder included), and another
   * track's chunks are decoded when they are shown.
   * A chunk's duration may be left out: the next chunk's time gives it.
   * `meta.description` is the description the chunk is coded as, of those
   * `addDescription` gave (the track's own, 0, when left out).
   *
   * With the threaded loader, and once `onData` has returned a promise,
   * this returns a promise. It need not be awaited (calls are taken in
   * order, and a failure also rejects `finish`), but chunks not awaited
   * wait in memory while `onData` is slower than they come.
   */
  addChunk(track, chunk, meta = {}) {
    meta = checked(meta, CHUNK_OPTIONS, "addChunk");
    if (this.#finished) {
      throw new Error("the muxer is finished");
    }
    if (this.#queued.length > 0 || this.#awaited.video || this.#awaited.audio) {
      // Still waiting for a track's first chunk: held, in order.
      this.#hold({ track, chunk: this.#detach(chunk, meta) });
      return this.#asynchronous ? this.#work : undefined;
    }
    return this.#take(track, this.#detach(chunk, meta));
  }

  /** Queues a chunk for the module, saying first which description it is coded as when that changes. */
  #push(track, state, chunk) {
    this.#started = true;
    state.decoded ??= !Number.isNaN(chunk.decode);
    if (chunk.decode > state.latestDecode) {
      state.latestDecode = chunk.decode;
    }
    // The module needs the bytes when it gathers pieces, and once for a
    // track whose configuration is in its first key chunk.
    const withBytes = !this.#takesSizes || (state.needsBytes && chunk.key === 1);
    if (withBytes) {
      state.needsBytes = false;
    }
    let use;
    if (!state.inBand && chunk.description !== state.using) {
      use = chunk.description + 1;
      state.using = chunk.description;
    }
    this.#batch.push({ track, chunk, withBytes, use });
  }

  /** Holds a chunk while a track is awaited: no more than `MOST_QUEUED_BYTES` of them. */
  #hold(entry) {
    this.#queuedBytes += entry.chunk.size;
    if (this.#queuedBytes > MOST_QUEUED_BYTES) {
      const missing = ["video", "audio"].filter((kind) => this.#awaited[kind]).join(" and ");
      const error = new Error(`64 MiB of chunks came and the ${missing} track said to come has not: make the muxer with only the tracks that will come`);
      this.#failure = error;
      throw error;
    }
    this.#queued.push(entry);
  }

  /** A chunk as its bytes and times: nothing of the encoder's is kept. */
  #detach(chunk, meta) {
    let data;
    if (typeof chunk.copyTo === "function") {
      data = new Uint8Array(chunk.byteLength);
      chunk.copyTo(data);
    } else {
      // A copy: the caller may use its buffer again before this is written.
      data = view(chunk, "the chunk").slice();
    }
    const type = meta.type ?? chunk.type ?? (meta.key ? "key" : "delta");
    return {
      size: data.length,
      pieces: [data],
      description: meta.description ?? 0,
      timestamp: meta.timestamp ?? chunk.timestamp,
      decode: meta.dts ?? NaN,
      duration: meta.duration ?? chunk.duration ?? NaN,
      key: type === "key" ? 1 : 0,
    };
  }

  /**
   * `addChunk` for a `VideoEncoder`'s output callback, which is called
   * with `(chunk, metadata)`: the track is made from
   * `metadata.decoderConfig` when the first chunk brings it. Say so when
   * making the muxer (`{ video: true }`), so that it waits for the track
   * before writing anything.
   */
  addVideoChunk(chunk, metadata = {}) {
    return this.#addOf("video", chunk, metadata);
  }

  /** `addVideoChunk` for an `AudioEncoder`'s output callback (`{ audio: true }`). */
  addAudioChunk(chunk, metadata = {}) {
    return this.#addOf("audio", chunk, metadata);
  }

  #addOf(kind, chunk, metadata) {
    if (this.#named[kind] === null) {
      const config = metadata.decoderConfig;
      if (!config) {
        throw new Error(`the first ${kind} chunk must come with its metadata (decoderConfig), or give the muxer the config when making it`);
      }
      if (!this.#awaited[kind]) {
        throw new Error(`make the muxer with { ${kind}: true } so that it waits for the ${kind} track`);
      }
      // The tracks in the order video then audio, whichever came first.
      this.#named[kind] = { pending: config };
      this.#awaited[kind] = false;
      this.#hold({ kind, chunk: this.#detach(chunk, {}) });
      if (!this.#awaited.video && !this.#awaited.audio) {
        for (const each of ["video", "audio"]) {
          if (this.#named[each] && this.#named[each].pending) {
            this.#named[each] = this.addTrack(this.#named[each].pending, { rotation: metadata.rotation });
          }
        }
        return this.#release();
      }
      return this.#asynchronous ? this.#work : undefined;
    }
    if (typeof this.#named[kind] !== "number") {
      this.#hold({ kind, chunk: this.#detach(chunk, {}) });
      return this.#asynchronous ? this.#work : undefined;
    }
    return this.addChunk(this.#named[kind], chunk);
  }

  /** Writes the chunks held while a track was awaited, by time. */
  #release() {
    const queued = this.#queued;
    this.#queued = [];
    this.#queuedBytes = 0;
    for (const entry of queued) {
      if (entry.kind) {
        entry.track = this.#named[entry.kind];
      }
    }
    // By time, each track's chunks kept in the order they came: that is
    // their decoding order, in which a B-frame comes after a frame shown
    // later than it. So each chunk is placed by the latest time of its
    // track so far, which never goes back, and the sort is stable.
    const latest = new Map();
    const keyed = queued.map((entry) => {
      const time = Math.max(latest.get(entry.track) ?? -Infinity, entry.chunk.timestamp);
      latest.set(entry.track, time);
      return { entry, time };
    });
    keyed.sort((left, right) => left.time - right.time);
    let last;
    for (const { entry } of keyed) {
      last = this.#take(entry.track, entry.chunk);
    }
    return last;
  }

  #take(track, chunk) {
    const state = this.#tracks[track];
    if (!state) {
      throw new Error(`there is no track ${track}`);
    }
    if (state.text) {
      throw new Error(`track ${track} is a subtitle track: it takes cues (addCues)`);
    }
    this.#checkFree(state, track);
    const described = state.descriptions[chunk.description];
    if (!described) {
      throw new Error(`track ${track} has no description ${chunk.description}: addDescription gives its number`);
    }
    if (chunk.timestamp <= state.copied) {
      throw new Error(`a chunk at ${chunk.timestamp} µs comes after samples copied up to ${Math.round(state.copied)} µs: it would be shown among them`);
    }
    if (state.inBand && chunk.key === 1 && described.sets) {
      const [data] = chunk.pieces;
      const { at, own } = setsPlace(unitTypes(state.codec), data, described.lengthSize);
      if (!own) {
        chunk.pieces = [joined([data.subarray(0, at), described.sets, data.subarray(at)])];
        chunk.size = chunk.pieces[0].length;
      }
    }
    if (chunk.timestamp > state.latest) {
      state.latest = chunk.timestamp;
    }
    this.#push(track, state, chunk);
    if (this.#batch.length >= this.#batchLimit) {
      return this.#send();
    }
    return this.#asynchronous ? this.#work : undefined;
  }

  /** Hands the gathered chunks' times to the module and writes what there is to write. */
  #send() {
    const batch = this.#batch;
    this.#batch = [];
    if (batch.length === 0) {
      return this.#asynchronous ? this.#work : undefined;
    }
    const chunks = batch.map(({ track, chunk, withBytes, use }) => ({
      track,
      use,
      data: !withBytes ? null : chunk.pieces.length === 1 ? chunk.pieces[0] : joined(chunk.pieces),
      size: chunk.size,
      timestamp: chunk.timestamp,
      decode: chunk.decode,
      duration: chunk.duration,
      key: chunk.key,
    }));
    return this.#step(() => chain(this.#backend.muxChunks(this.#handle, chunks), (answer) => {
      // What the module wrote for a chunk (the file's start, a finished
      // piece) goes first, then the chunk itself when the module took
      // only its size.
      const gone = [];
      for (let index = 0; index < answer.outputs.length; index += 1) {
        this.#write(answer.outputs[index], gone);
        if (!batch[index].withBytes && (answer.code === 0 || index + 1 < answer.outputs.length)) {
          for (const piece of batch[index].chunk.pieces) {
            this.#write(piece, gone);
          }
        }
      }
      this.#endRange(gone);
      return this.#deliver(gone, () => {
        if (answer.code !== 0) {
          throw new Error(`the chunk was not added: ${answer.message}`);
        }
      });
    }));
  }

  /**
   * Gives `onData` the pieces `gone`, `[data, position]` each, one after
   * another, then runs `next`: at once as long as `onData` returns no
   * promise, and from the first one on each piece once the one before it
   * is taken. A rejected one is the mux's failure.
   */
  #deliver(gone, next) {
    for (let index = 0; index < gone.length; index += 1) {
      const taken = this.#onData(...gone[index]);
      if (typeof taken?.then === "function") {
        const rest = async () => {
          await taken;
          for (const piece of gone.slice(index + 1)) {
            if (this.#closed) {
              throw new Error("the muxer was closed");
            }
            await this.#onData(...piece);
          }
          return next();
        };
        return rest();
      }
    }
    return next();
  }

  /** Puts the range gathered among the pieces for `onData`, if there is one. */
  #endRange(gone) {
    const range = this.#range;
    this.#range = null;
    if (range) {
      gone.push([range, range.position]);
    }
  }

  /** Writes bytes, or a range of a source (`{ blob, start, end }`): to the file gathered, or among the pieces `gone` to `onData`. */
  #write(bytes, gone) {
    if (!(bytes instanceof Uint8Array)) {
      const { blob, start, end } = bytes;
      if (end <= start) {
        return;
      }
      if (!this.#onData) {
        this.#gathered.copy(blob, start, end);
      } else if (this.#range && this.#range.blob === blob && this.#range.end === start) {
        this.#range.end = end;
      } else {
        this.#endRange(gone);
        this.#range = { blob, start, end, position: this.#position };
      }
      this.#position += end - start;
      return;
    }
    if (bytes.length === 0) {
      return;
    }
    this.#endRange(gone);
    if (this.#onData) {
      gone.push([bytes, this.#position]);
    } else {
      this.#gathered.add(bytes);
    }
    this.#position += bytes.length;
  }

  /**
   * Gives track `track` the padding its encoder put after the last
   * sample (samples of a channel; a video track's ticks), at any time
   * before `finish`: what a streaming encoder's `finish` says
   * (`createAudioEncoder`). MP4, MOV and M4A cut it with the edit list.
   */
  setPadding(track, padding) {
    if (this.#finished) {
      throw new Error("the muxer is finished");
    }
    if (!Number.isInteger(padding) || padding < 0) {
      throw new TypeError("padding is a count of samples");
    }
    this.#send();
    return this.#step(() => chain(this.#backend.muxPadding(this.#handle, track, padding), (answer) => {
      if (answer.code !== 0) {
        throw new Error(`the padding was not set: ${answer.message}`);
      }
    }));
  }

  /** Bytes written so far. */
  get size() {
    return this.#position;
  }

  /**
   * Ends the file. What is left is written (to `onData`, each call with
   * the position its bytes belong at: the last calls go back over the
   * file's start, to state the media's length and, with `faststart`, to
   * put the index in the room left for it (a muxer made without
   * `onData` left none: it puts the index in before the media here, and
   * the file is no longer than its media and its index); for WebM and Matroska, to
   * state the file's size, where its seek index is and its duration: a
   * file left without them still plays, and seeks less well). Returns
   * `{ size, warnings, bytes, blob, layout }`: `bytes` is the whole file
   * when the muxer was made without `onData`, otherwise null; when samples
   * of a `Blob` were copied into it, `blob` is the file instead (slices of
   * the source and what lies between) and `bytes` null; `layout` is where
   * the index went: `"faststart"`, or `"end"` (asked for, or a `reserve`
   * too small for it), or `"fragmented"`. A promise with the
   * threaded loader.
   */
  finish() {
    if (this.#finished) {
      throw new Error("the muxer is finished");
    }
    this.#tracks.forEach((state, track) => this.#checkFree(state, track));
    if (this.#queued.length > 0 || this.#awaited.video || this.#awaited.audio) {
      // A track that never came: write what did.
      for (const kind of ["video", "audio"]) {
        this.#awaited[kind] = false;
        if (this.#named[kind] && this.#named[kind].pending) {
          this.#named[kind] = this.addTrack(this.#named[kind].pending);
        }
      }
      this.#release();
    }
    this.#finished = true;
    this.#send();
    return this.#step(() => {
      const handle = this.#handle;
      this.#handle = null;
      return chain(this.#backend.muxFinish(handle), (answer) => {
        if (answer.code !== 0) {
          throw new Error(`the file was not finished: ${answer.message}`);
        }
        const rows = answer.aux.split("\n").map((row) => row.split(" "));
        let at = 0;
        const patches = [];
        const gone = [];
        let indexLast = false;
        // The index of a file gathered here with `faststart`: it goes in
        // before the media, which moves on by its length.
        let inserted = null;
        for (const [kind, first, second] of rows) {
          if (kind === "tail") {
            this.#write(answer.bytes.subarray(at, at + Number(first)), gone);
            at += Number(first);
          } else if (kind === "patch") {
            patches.push({ offset: Number(first), bytes: answer.bytes.subarray(at, at + Number(second)) });
            at += Number(second);
          } else if (kind === "index") {
            indexLast = first === "last";
          } else if (kind === "insert") {
            inserted = { offset: Number(first), bytes: answer.bytes.subarray(at, at + Number(second)) };
            at += Number(second);
          }
        }
        let bytes = null;
        let blob = null;
        if (this.#onData) {
          for (const patch of patches) {
            gone.push([patch.bytes, patch.offset]);
          }
        } else if (this.#gathered.copies.length > 0) {
          blob = this.#gathered.assemble(patches, inserted, MIME[this.#format] ?? "");
          this.#gathered = null;
          this.#position = blob.size;
        } else if (this.#gathered.growing) {
          bytes = this.#gathered.finish(patches, inserted);
          if (inserted) {
            this.#position += inserted.bytes.length;
          }
        } else {
          const moved = inserted ? inserted.bytes.length : 0;
          const moves = (offset) => (inserted && offset >= inserted.offset ? moved : 0);
          bytes = new Uint8Array(this.#position + moved);
          let offset = 0;
          for (const piece of this.#gathered.pieces) {
            if (inserted && offset < inserted.offset && offset + piece.length > inserted.offset) {
              // The index falls inside this piece: its two parts.
              const before = inserted.offset - offset;
              bytes.set(piece.subarray(0, before), offset);
              bytes.set(piece.subarray(before), inserted.offset + moved);
            } else {
              bytes.set(piece, offset + moves(offset));
            }
            offset += piece.length;
          }
          this.#gathered = null;
          for (const patch of patches) {
            // A patch is placed in the file as it was written.
            bytes.set(patch.bytes, patch.offset + moves(patch.offset));
          }
          if (inserted) {
            bytes.set(inserted.bytes, inserted.offset);
            this.#position += moved;
          }
        }
        const named = { end: "end", reserve: "faststart", front: "faststart", fragmented: "fragmented" };
        const layout = indexLast ? "end" : (named[this.#layout] ?? "end");
        const made = { size: this.#position, warnings: [...(answer.warnings ? answer.warnings.split("\n") : []), ...this.#notes], bytes, blob, layout };
        return this.#deliver(gone, () => made);
      });
    });
  }

  /** Drops the muxer without finishing its file. */
  close() {
    this.#finished = true;
    this.#closed = true;
    this.#batch = [];
    this.#queued = [];
    const handle = this.#handle;
    this.#handle = null;
    if (handle !== null) {
      this.#backend.muxClose(handle);
    }
  }
}

/** Samples copied at once, the most bytes of them when they are read, and what is read of one to see where parameter sets go. */
const COPY_SAMPLES = 4096;
const COPY_BYTES = 8 << 20;
const COPY_HEAD = 64;

/**
 * A reader of `source`: a `Blob`, or `{ size, read(offset, length) }`.
 * Each read of a `Blob` is a new buffer, for a caller that keeps it.
 */
function reader(source) {
  const isBlob = typeof Blob !== "undefined" && source instanceof Blob;
  return isBlob
    ? async (offset, length) => new Uint8Array(await source.slice(offset, offset + length).arrayBuffer())
    : async (offset, length) => view(await source.read(offset, length), "what read returns");
}
/**
 * Bytes of a `Blob` read at once while a copy reads a file through from
 * one range to the next. Each read of a `Blob` costs a turn of the event
 * loop or more (in Chrome, a round trip to the browser's process).
 */
const BLOCK = 4 << 20;

/**
 * A reader of `source` for a caller that copies what each read returns
 * at once (into the module): good until the next read. A `Blob` is read
 * as asked until two reads follow one another; from then on a block of
 * `BLOCK` bytes at a time, the next block read while the module works on
 * the one before; in a worker with `FileReaderSync`, which takes no turn
 * of the event loop. Each block is a buffer of its own (`arrayBuffer()`),
 * as `decodeAudio` reads (`sublime-decode.js`), not a BYOB reader into
 * one buffer used again as 1.4.1 read: in Chrome 158 a BYOB read of a
 * `Blob`'s stream was seen to never settle, at random, hundreds of reads
 * into a file. The cost is a block's buffer of garbage a read through
 * (two are alive at once, the block in hand and the one ahead), which
 * the engine collects as it goes.
 */
function readingAhead(source) {
  const isBlob = typeof Blob !== "undefined" && source instanceof Blob;
  if (!isBlob) {
    return reader(source);
  }
  const size = source.size;
  const sync = typeof FileReaderSync === "function" ? new FileReaderSync() : null;
  const read = async (offset, length) => new Uint8Array(await source.slice(offset, offset + length).arrayBuffer());
  /** The bytes last read, `{ start, bytes }`, and the block being read after them. */
  let block = null;
  let ahead = null;
  /** Where the last read asked for ended. */
  let end = -1;
  return async (offset, length) => {
    if (block && offset >= block.start && offset + length <= block.start + block.bytes.length) {
      end = offset + length;
      return block.bytes.subarray(offset - block.start, offset - block.start + length);
    }
    const onward = offset === end;
    end = offset + length;
    const wanted = onward ? Math.max(length, Math.min(BLOCK, size - offset)) : length;
    if (sync) {
      block = { start: offset, bytes: new Uint8Array(sync.readAsArrayBuffer(source.slice(offset, offset + wanted))) };
      return block.bytes.subarray(0, length);
    }
    let reading;
    if (ahead && ahead.start === offset && ahead.length >= length) {
      reading = ahead.reading;
    } else {
      // Not where the block ahead starts: that one is dropped, and this
      // range read on its own.
      reading = read(offset, wanted);
    }
    ahead = null;
    block = { start: offset, bytes: await reading };
    const next = offset + block.bytes.length;
    if (onward && next < size) {
      const nextLength = Math.min(BLOCK, size - next);
      ahead = { start: next, length: nextLength, reading: read(next, nextLength) };
      // Met when it is taken, or not at all.
      ahead.reading.catch(() => {});
    }
    return block.bytes.subarray(0, length);
  };
}

/** Runs `ask` until it stops asking for ranges of the source, feeding each. */
async function gather(backend, source, ask) {
  const read = readingAhead(source);
  await backend.planBegin(source.size);
  try {
    // The module asks for the file's index a range at a time; a file
    // with its index in one place takes three or four rounds.
    for (let round = 0; ; round += 1) {
      const answer = await ask();
      if (answer.code !== NEED) {
        return answer;
      }
      if (round > 4_000_000) {
        throw new Error("the file's index could not be gathered");
      }
      for (const row of answer.aux.split("\n")) {
        const [offset, length] = row.split(" ").map(Number);
        const bytes = await read(offset, length);
        if (bytes.length !== length) {
          throw new Error(`the source gave ${bytes.length} bytes at ${offset}, not the ${length} asked for`);
        }
        const fed = await backend.planFeed(offset, bytes);
        if (fed.code !== 0) {
          throw new Error(fed.message);
        }
      }
    }
  } finally {
    await backend.planEnd();
  }
}

/**
 * Runs the copy of `from` into `to` that reads the source through
 * (`file_stream` in the module): asks for a round, hands `take` the pieces
 * it made (each a Uint8Array or `{ offset, length }` of the source, in the
 * new file's order), feeds the slice of the source it wants, and so on to
 * the end. `keep`: whether pieces are made at all; `least`: the least
 * bytes of a frame that comes as a range. Resolves to the last answer,
 * the patches (`{ offset, bytes }`, written over the new file in order),
 * the new file's size, how much of the source was read and the most the
 * module held of it at once, and how many pieces were ranges.
 */
async function through(backend, read, length, from, to, optionText, keep, least, take) {
  await backend.planBegin(length);
  try {
    for (let round = 0; ; round += 1) {
      const answer = await backend.planStream(from, to, optionText, keep, least);
      const pieces = [];
      const patches = [];
      let need = null;
      let size = 0;
      let fed = 0;
      let held = 0;
      let ranges = 0;
      let rangeBytes = 0;
      let at = 0;
      for (const row of answer.aux ? answer.aux.split("\n") : []) {
        const [kind, first, second] = row.split(" ");
        if (kind === "bytes") {
          pieces.push(answer.bytes.subarray(at, at + Number(first)));
          at += Number(first);
        } else if (kind === "copy") {
          pieces.push({ offset: Number(first), length: Number(second) });
        } else if (kind === "need") {
          need = { offset: Number(first), length: Number(second) };
        } else if (kind === "patch") {
          patches.push({ offset: Number(first), bytes: answer.bytes.subarray(at, at + Number(second)) });
          at += Number(second);
        } else if (kind === "size") {
          size = Number(first);
        } else if (kind === "read") {
          fed = Number(first);
          held = Number(second);
        } else if (kind === "ranges") {
          ranges = Number(first);
          rangeBytes = Number(second);
        }
      }
      if (pieces.length > 0) {
        await take(pieces);
      }
      if (answer.code !== NEED) {
        return { answer, patches, size, read: fed, held, ranges, rangeBytes };
      }
      if (round > 64_000_000) {
        throw new Error("the copy did not come to an end");
      }
      if (need && need.length > 0) {
        const bytes = await read(need.offset, need.length);
        if (bytes.length !== need.length) {
          throw new Error(`the source gave ${bytes.length} bytes at ${need.offset}, not the ${need.length} asked for`);
        }
        const fedAnswer = await backend.planFeed(need.offset, bytes);
        if (fedAnswer.code !== 0) {
          throw new Error(fedAnswer.message);
        }
      }
    }
  } finally {
    await backend.planEnd();
  }
}

/**
 * The new file as `Blob` parts, put together a round of pieces at a
 * time (each a Uint8Array or `{ offset, length }` of `source`). A range
 * that goes on where the one before it ended, with nothing between, is
 * joined to it, across rounds too, and the run becomes one slice of the
 * source: every slice is a `Blob` of its own to the browser, and Firefox
 * copies a `Blob` of thousands of a file's slices whole into its parent
 * process when it is given a URL (`URL.createObjectURL`). The bytes made
 * in a round go into one `Blob` at its end, and are let go.
 */
function assembler(source) {
  const parts = [];
  let run = null;
  let made = [];
  let slices = 0;
  const endRun = () => {
    if (run) {
      parts.push(source.slice(run.offset, run.offset + run.length));
      slices += 1;
      run = null;
    }
  };
  const endMade = () => {
    if (made.length > 0) {
      parts.push(new Blob(made));
      made = [];
    }
  };
  return {
    add(pieces) {
      for (const piece of pieces) {
        if (piece instanceof Uint8Array) {
          if (piece.length > 0) {
            endRun();
            made.push(piece);
          }
        } else if (piece.length > 0) {
          endMade();
          if (run && run.offset + run.length === piece.offset) {
            run.length += piece.length;
          } else {
            endRun();
            run = { offset: piece.offset, length: piece.length };
          }
        }
      }
      endMade();
    },
    /** The parts end to end, and how many are slices of the source. */
    finish() {
      endRun();
      endMade();
      return { parts, slices };
    },
  };
}

/** `patches` written over `parts`, an array of Blobs end to end, each patch where it lies. */
function patched(parts, patches) {
  for (const patch of patches) {
    let start = 0;
    let offset = patch.offset;
    let bytes = patch.bytes;
    const total = parts.reduce((sum, part) => sum + part.size, 0);
    if (offset + bytes.length > total) {
      // Not within the file: left out, as a conversion leaves it.
      continue;
    }
    for (let index = 0; index < parts.length && bytes.length > 0; index += 1) {
      const part = parts[index];
      const end = start + part.size;
      if (offset < end) {
        const inside = offset - start;
        const count = Math.min(bytes.length, part.size - inside);
        parts[index] = new Blob([part.slice(0, inside), bytes.subarray(0, count), part.slice(inside + count)]);
        bytes = bytes.subarray(count);
        offset += count;
      }
      start = end;
    }
  }
  return parts;
}

/**
 * The copy out of Matroska, WebM, Ogg or MPEG-TS, which have no index to
 * plan one from: the source is read through once, a few megabytes at a
 * time, by the demuxer and muxer a conversion runs, and the new file comes
 * out in pieces. See `Sublime.remux` for what the result holds.
 */
async function remuxThrough(backend, source, from, to, optionText, least, wantsBlob, turn) {
  const isBlob = wantsBlob && typeof Blob !== "undefined" && source instanceof Blob;
  // Every read is fed to the module, or copied, before the next.
  const read = readingAhead(source);
  // With a `Blob` the new file is put together as it is made: the bytes
  // made in a round are copied into a `Blob` and let go, and runs of the
  // source are slices of it (`assembler`). Without one the first pass
  // only measures, and `writeTo` makes the file.
  const assembly = assembler(source);
  const take = (pieces) => assembly.add(pieces);
  const first = await through(
    backend, read, source.size, from, to, optionText, isBlob ? 1 : 0, isBlob ? least : 0, isBlob ? take : () => {},
  );
  const { answer, patches, size } = first;
  const status = STATUS[answer.code] ?? "failed";
  const converted = status === "converted" || status === "converted-with-loss";
  const { losses, error = null } = answer.report ? JSON.parse(answer.report) : { losses: [] };
  // The patches outlive the answer whose bytes they are views of.
  const kept = patches.map((patch) => ({ offset: patch.offset, bytes: patch.bytes.slice() }));
  const { parts, slices } = assembly.finish();
  const blob = converted && isBlob ? new Blob(patched(parts, kept), { type: MIME[to] ?? "" }) : null;
  return {
    status,
    message: answer.message,
    warnings: answer.warnings ? answer.warnings.split("\n") : [],
    losses,
    error,
    crashed: false,
    pieces: [],
    size: converted ? size : 0,
    blob,
    /** Bytes of the source read to make the copy, and the most of it the module held at once. */
    read: first.read,
    held: first.held,
    /** How many pieces of `blob` are slices of the source, and the bytes they stand for. */
    ranges: isBlob ? slices : 0,
    rangeBytes: isBlob ? first.rangeBytes : 0,
    /**
     * Writes the file through `write(bytes, position)`, which may return
     * a promise, in order and `chunkBytes` at most at a time. From a
     * `Blob` source the file is already made (`blob`) and is read back;
     * otherwise the source is read through a second time and the file
     * written as it is made, so nothing larger than a few megabytes is
     * ever held.
     */
    async writeTo(write, chunkBytes = 4 << 20) {
      if (!converted) {
        return 0;
      }
      if (blob) {
        for (let position = 0; position < size; ) {
          const count = Math.min(chunkBytes, size - position);
          await write(new Uint8Array(await blob.slice(position, position + count).arrayBuffer()), position);
          position += count;
        }
        return size;
      }
      return turn(async () => {
        let position = 0;
        const hand = async (bytes) => {
          // What the first pass learned goes over the start as it passes.
          for (const patch of kept) {
            const begin = Math.max(patch.offset, position);
            const end = Math.min(patch.offset + patch.bytes.length, position + bytes.length);
            if (begin < end && patch.offset + patch.bytes.length <= size) {
              bytes.set(patch.bytes.subarray(begin - patch.offset, end - patch.offset), begin - position);
            }
          }
          for (let done = 0; done < bytes.length; done += chunkBytes) {
            await write(bytes.subarray(done, Math.min(bytes.length, done + chunkBytes)), position + done);
          }
          position += bytes.length;
        };
        const second = await through(backend, read, source.size, from, to, optionText, 1, 0, async (pieces) => {
          for (const piece of pieces) {
            if (piece instanceof Uint8Array) {
              await hand(piece);
              continue;
            }
            for (let done = 0; done < piece.length; ) {
              const count = Math.min(chunkBytes, piece.length - done);
              await hand((await read(piece.offset + done, count)).slice());
              done += count;
            }
          }
        });
        if (second.answer.code !== answer.code || position !== size) {
          throw new Error(
            second.answer.code === answer.code
              ? `the source changed while it was copied: ${position} bytes were written of ${size}`
              : `the source changed while it was copied: ${second.answer.message}`,
          );
        }
        return position;
      });
    },
  };
}

/** What a media file holds; see `Sublime.probe`. Throws when it is not one. */
export async function probe(backend, source) {
  const answer = await gather(backend, source, () => backend.planInfo());
  if (answer.code !== 0) {
    throw new Error(answer.message);
  }
  return JSON.parse(answer.message);
}

/**
 * A stream copy of a file that stays where it is; see `Sublime.remux`.
 * `source` is a `Blob` (a `File`), or `{ size, read(offset, length) }`
 * whose `read` returns the bytes or a promise of them.
 */
export async function remux(backend, source, from, to, options = {}, turn = (work) => work()) {
  const isBlob = typeof Blob !== "undefined" && source instanceof Blob;
  const read = reader(source);
  // `sliceBytes` and `blob` are this file's own, for a copy read through:
  // see `SLICE_LEAST`, and `blob: false` leaves the new file to `writeTo`.
  const { sliceBytes, blob: wantsBlob, subtitles } = named(options);
  const copyOptions = Object.fromEntries(Object.entries(options).filter(([key]) => !["sliceBytes", "slice-bytes", "blob", "subtitles"].includes(key)));
  const least = Math.max(0, Math.min(0xFFFFFFFF, Math.floor(Number(sliceBytes ?? SLICE_LEAST)) || 0));
  const optionText = [lines(copyOptions), subtitleLines(await readSubtitles(subtitles))].filter(Boolean).join("\n");
  const answer = await gather(backend, source, () => backend.planRun(from, to, optionText));
  if (answer.code === NO_PATH) {
    // No index to plan the copy from: read through, if the pair is one
    // of those (the answer says when it is not).
    return remuxThrough(backend, source, from, to, optionText, least, wantsBlob !== false, turn);
  }
  const status = STATUS[answer.code] ?? "failed";
  const converted = status === "converted" || status === "converted-with-loss";
  const { losses, error = null } = answer.report ? JSON.parse(answer.report) : { losses: [] };
  const pieces = [];
  let size = 0;
  if (converted) {
    let at = 0;
    for (const row of answer.aux.split("\n")) {
      const [kind, first, second] = row.split(" ");
      if (kind === "bytes") {
        pieces.push(answer.bytes.subarray(at, at + Number(first)));
        at += Number(first);
        size += Number(first);
      } else if (kind === "copy") {
        pieces.push({ offset: Number(first), length: Number(second) });
        size += Number(second);
      }
    }
  }
  const result = {
    status,
    message: answer.message,
    warnings: answer.warnings ? answer.warnings.split("\n") : [],
    losses,
    error,
    crashed: false,
    pieces,
    size,
    blob: null,
    /**
     * Writes the file through `write(bytes, position)`, which may return
     * a promise: the source is read `chunkBytes` at a time (4 MiB), so
     * nothing larger is ever held.
     */
    async writeTo(write, chunkBytes = 4 << 20) {
      let position = 0;
      for (const piece of pieces) {
        if (piece instanceof Uint8Array) {
          await write(piece, position);
          position += piece.length;
          continue;
        }
        for (let done = 0; done < piece.length; ) {
          const take = Math.min(chunkBytes, piece.length - done);
          const bytes = await read(piece.offset + done, take);
          await write(bytes, position);
          position += take;
          done += take;
        }
      }
      return position;
    },
  };
  if (converted && isBlob) {
    // Slices of the source are references: the browser copies nothing
    // until the blob is read, and then from disk to wherever it goes.
    const assembly = assembler(source);
    assembly.add(pieces);
    result.blob = new Blob(assembly.finish().parts, { type: MIME[to] ?? "" });
  }
  return result;
}

/** An error the demuxer named: `code` is `damaged`, `not-video`, `container-unsupported` (with `container`), `codec-unsupported` (with `codec`) or `failed`. */
export class DemuxError extends Error {
  constructor({ code = "failed", message = "the file could not be opened for its packets", codec, container } = {}) {
    super(message);
    this.name = "DemuxError";
    this.code = code;
    if (codec !== undefined) {
      this.codec = codec;
    }
    if (container !== undefined) {
      this.container = container;
    }
  }
}

function demuxFailure(message) {
  let fields;
  try {
    fields = JSON.parse(message);
  } catch {
    fields = { code: "failed", message };
  }
  return new DemuxError(fields);
}

/** How far a track's flags are checked against its samples, as the module numbers it. */
const FLAG_LEVELS = { container: 0, keys: 1, all: 2 };

/**
 * Samples of one track that lie this close together in the file are read
 * with one read of the source (a track's samples take turns with the
 * other tracks' in a file, so there are gaps between them), up to this
 * many bytes at once.
 */
const PACKET_GAP = 64 << 10;
const PACKET_RUN = 16 << 20;

/** Runs `ask` on demuxer `handle` until it stops asking for ranges of the source, feeding each. */
async function demuxRounds(backend, handle, read, ask, reached) {
  for (let round = 0; ; round += 1) {
    const answer = await ask();
    if (answer.code === 0) {
      return answer;
    }
    if (answer.code !== NEED) {
      throw demuxFailure(answer.message);
    }
    if (round > 16_000_000) {
      throw new DemuxError({ message: "the file's index could not be gathered" });
    }
    for (const row of answer.aux.split("\n")) {
      const [offset, length] = row.split(" ").map(Number);
      const bytes = await read(offset, length);
      if (bytes.length !== length) {
        throw new DemuxError({ message: `the source gave ${bytes.length} bytes at ${offset}, not the ${length} asked for` });
      }
      const fed = await backend.demuxFeed(handle, offset, bytes);
      if (fed.code !== 0) {
        throw new DemuxError({ message: fed.message });
      }
      reached?.(offset + length);
    }
  }
}

function bytesOfHex(text) {
  const bytes = new Uint8Array(text.length / 2);
  for (let at = 0; at < bytes.length; at += 1) {
    bytes[at] = Number.parseInt(text.slice(at * 2, at * 2 + 2), 16);
  }
  return bytes;
}

/** Packets the module put together, as `demux.rs`'s `packets_out` lays them out: `{ pts, duration, flags, data }` each, `data` a buffer of its own. */
function fetchedPackets(bytes) {
  const table = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const count = bytes.byteLength >= 4 ? table.getUint32(0, true) : 0;
  const packets = [];
  let at = bytes.byteOffset + 4 + count * 20;
  for (let number = 0; number < count; number += 1) {
    const row = 4 + number * 20;
    const duration = table.getUint32(row + 8, true);
    const size = table.getUint32(row + 12, true);
    packets.push({
      pts: table.getFloat64(row, true),
      duration: duration === 0xffffffff ? null : duration,
      flags: table.getUint32(row + 16, true),
      data: new Uint8Array(bytes.buffer.slice(at, at + size)),
    });
    at += size;
  }
  return packets;
}

/**
 * A media file opened for its packets: what `sublime.openDemuxer` resolves
 * to; see there and `wasm/README.md`.
 */
export class Demuxer {
  #backend;
  #handle;
  #read;
  #again;
  #packets;
  #fresh;
  #progress;
  #size;
  #places = new Map();
  #direct = new Map();
  #indexes = new Map();
  #work = Promise.resolve();
  #closed = false;

  constructor(backend, handle, source, read, described, onIndexProgress) {
    /** The file as it was given, for what copies from it (`Muxer.copySamples`). */
    Object.defineProperty(this, "source", { value: source });
    this.#backend = backend;
    this.#handle = handle;
    this.#read = read;
    this.#progress = onIndexProgress;
    this.#size = source.size;
    // Packets the module puts together are read apart from the pass
    // that makes the index: each reads on from where it was.
    this.#again = readingAhead(source);
    const isBlob = typeof Blob !== "undefined" && source instanceof Blob;
    const sync = isBlob && typeof FileReaderSync === "function" ? new FileReaderSync() : null;
    // A read of a `Blob` is a buffer of its own; what `read` of another
    // source returns may be a view of something it keeps.
    this.#fresh = isBlob;
    this.#packets = !isBlob
      ? async (offset, length) => view(await source.read(offset, length), "what read returns")
      : sync
        ? async (offset, length) => new Uint8Array(sync.readAsArrayBuffer(source.slice(offset, offset + length)))
        : async (offset, length) => new Uint8Array(await source.slice(offset, offset + length).arrayBuffer());
    this.tracks = [];
    this.#describe(described);
  }

  /** Takes the module's description of the file: again once a file read through is read to its end, into the same track objects. */
  #describe(described) {
    const { tracks, creationTime, ...facts } = described;
    Object.assign(this, facts);
    /** When the file says it was made (ISO 8601), or null. */
    this.creationTime = creationTime === null ? null : new Date(creationTime * 1000).toISOString();
    for (const { index, direct, description, ...track } of tracks) {
      this.#places.set(track.id, index);
      this.#direct.set(index, direct);
      const fields = { ...track, description: description === null ? null : bytesOfHex(description) };
      const known = this.tracks.find((held) => held.id === track.id);
      if (known) {
        Object.assign(known, fields);
      } else {
        this.tracks.push(fields);
      }
    }
  }

  #place(trackId) {
    if (this.#closed) {
      throw new DemuxError({ message: "the demuxer is closed" });
    }
    const place = this.#places.get(trackId);
    if (place === undefined) {
      throw new RangeError(`the file has no track ${trackId}`);
    }
    return place;
  }

  /** Runs `work` after everything asked of the module before it: one file's reads of the source take turns. */
  #queue(work) {
    const run = this.#work.then(work);
    this.#work = run.catch(() => {});
    return run;
  }

  /**
   * Reads a file without an index of its own on (Matroska, WebM,
   * MPEG-TS): to its end, or until `samples` samples of the track at
   * `place` are indexed. At the end the tracks say what only the whole
   * file says.
   */
  async #scan(place = -1, samples = 0) {
    if (this.indexComplete) {
      return;
    }
    if (this.#closed) {
      throw new DemuxError({ message: "the demuxer is closed" });
    }
    const backend = this.#backend;
    const handle = this.#handle;
    const progress = this.#progress;
    const size = this.#size;
    let furthest = 0;
    const reached = progress
      ? (end) => {
        furthest = Math.max(furthest, Math.min(end, size));
        progress(furthest, size);
      }
      : null;
    const answer = await demuxRounds(backend, handle, this.#read, () => backend.demuxScan(handle, place, samples), reached);
    const described = JSON.parse(answer.message);
    if (described.indexComplete) {
      this.#describe(described);
      progress?.(size, size);
    } else {
      // Whether a track's packets are runs of the file is known from
      // its first packet on.
      for (const { index, direct } of described.tracks) {
        this.#direct.set(index, direct);
      }
    }
  }

  /**
   * The whole sample index of track `trackId` (a track's `id`), in decode
   * order. `flags` says how far the flags are checked against the samples:
   * `"container"` (what the file's index says and its times show; nothing
   * is read), `"keys"` (the default: the first bytes of every sample the
   * file calls a key are read, some hundreds of bytes each), `"all"` (of
   * every sample). The same object is given again for the same track
   * until more is asked of the flags; its arrays are the caller's. A
   * Matroska, WebM or MPEG-TS file opened with `index: "lazy"` is read
   * through first (`onIndexProgress`); its flags are always from every
   * sample.
   */
  index(trackId, { flags = "keys" } = {}) {
    if (!(flags in FLAG_LEVELS)) {
      return Promise.reject(new TypeError('flags must be "container", "keys" or "all"'));
    }
    let place;
    try {
      place = this.#place(trackId);
    } catch (error) {
      return Promise.reject(error);
    }
    return this.#queue(() => this.#index(place, flags));
  }

  async #index(place, flags) {
    const held = this.#indexes.get(place);
    const detached = held && held.count > 0 && held.size.buffer.byteLength === 0;
    if (held && !detached && FLAG_LEVELS[held.flagsFrom] >= FLAG_LEVELS[flags]) {
      return held;
    }
    if (this.#closed) {
      throw new DemuxError({ message: "the demuxer is closed" });
    }
    await this.#scan();
    const backend = this.#backend;
    const handle = this.#handle;
    await demuxRounds(backend, handle, this.#read, () => backend.demuxVerify(handle, place, FLAG_LEVELS[flags]));
    const answer = await backend.demuxIndex(handle, place);
    if (answer.code !== 0) {
      throw new DemuxError({ message: answer.message });
    }
    const { count, timescale, startTicks, presentedTicks, reorderDepth, flagsFrom } = JSON.parse(answer.message);
    // Each column a buffer of its own, so any of them can be transferred.
    const bytes = answer.bytes;
    let at = bytes.byteOffset;
    const column = (Kind, width) => {
      const values = new Kind(bytes.buffer.slice(at, at + count * width));
      at += count * width;
      return values;
    };
    const index = {
      count,
      timescale,
      offset: column(Float64Array, 8),
      dts: column(Float64Array, 8),
      size: column(Uint32Array, 4),
      ptsOffset: column(Int32Array, 4),
      duration: column(Uint32Array, 4),
      flags: column(Uint8Array, 1),
      keyframes: null,
      startTicks,
      presentedTicks,
      reorderDepth,
      flagsFrom,
    };
    let keys = 0;
    for (let sample = 0; sample < count; sample += 1) {
      keys += index.flags[sample] & 1;
    }
    index.keyframes = new Uint32Array(keys);
    for (let sample = 0, next = 0; sample < count; sample += 1) {
      if (index.flags[sample] & 1) {
        index.keyframes[next] = sample;
        next += 1;
      }
    }
    this.#indexes.set(place, index);
    return index;
  }

  /**
   * Packets `first` to `first + count - 1` of track `trackId` in decode
   * order, fewer where the track ends: `{ sample, data }` each, `data` a
   * Uint8Array with a buffer of its own. Nothing but these is held. Of a
   * file opened with `index: "lazy"` and not read through yet, the file
   * is read on as far as the last packet asked for.
   */
  async read(trackId, first, count) {
    const place = this.#place(trackId);
    if (!Number.isInteger(first) || !Number.isInteger(count) || first < 0 || count < 0) {
      throw new RangeError("first and count must be whole numbers, not negative");
    }
    if (this.indexComplete && this.#direct.get(place)) {
      return this.#ranged(place, first, count);
    }
    return this.#queue(async () => {
      await this.#scan(place, first + count);
      if (this.#direct.get(place)) {
        return this.#ranged(place, first, count);
      }
      // Put together by the module from the ranges it asks for, 32 MiB
      // of packets a call at most.
      const backend = this.#backend;
      const handle = this.#handle;
      const packets = [];
      while (packets.length < count) {
        const from = first + packets.length;
        const answer = await demuxRounds(backend, handle, this.#again,
          () => backend.demuxFetch(handle, place, from, count - packets.length));
        const fetched = fetchedPackets(answer.bytes);
        if (fetched.length === 0) {
          break;
        }
        for (const { data } of fetched) {
          packets.push({ sample: first + packets.length, data });
        }
      }
      return packets;
    });
  }

  /** Packets that are runs of the file, read from the source by where the module says they lie. */
  async #ranged(place, first, count) {
    const answer = await this.#backend.demuxRanges(this.#handle, place, first, count);
    const table = new DataView(answer.bytes.buffer, answer.bytes.byteOffset, answer.bytes.byteLength);
    const found = Math.floor(answer.bytes.byteLength / 12);
    const packets = [];
    for (let at = 0; at < found; ) {
      // A run of samples that lie close together: one read.
      const start = table.getFloat64(at * 12, true);
      let end = start + table.getUint32(at * 12 + 8, true);
      let last = at + 1;
      while (last < found) {
        const offset = table.getFloat64(last * 12, true);
        const next = offset + table.getUint32(last * 12 + 8, true);
        if (offset < end || offset - end > PACKET_GAP || next - start > PACKET_RUN) {
          break;
        }
        end = next;
        last += 1;
      }
      const bytes = await this.#packets(start, end - start);
      if (bytes.length !== end - start) {
        throw new DemuxError({ message: `the source gave ${bytes.length} bytes at ${start}, not the ${end - start} asked for` });
      }
      const whole = this.#fresh && last === at + 1 && bytes.byteOffset === 0 && bytes.buffer.byteLength === bytes.length;
      for (; at < last; at += 1) {
        const offset = table.getFloat64(at * 12, true) - start;
        const size = table.getUint32(at * 12 + 8, true);
        packets.push({ sample: first + at, data: whole ? bytes : bytes.slice(offset, offset + size) });
      }
    }
    return packets;
  }

  /**
   * When the key frames of track `trackId` are shown, as far as is known
   * without reading the file through: `{ timescale, pts, complete }`,
   * `pts` a Float64Array in the track's timescale, rising. With the
   * index in hand (always, for the MP4 family) these are its sync
   * samples and `complete` is true; of a Matroska or WebM file opened
   * with `index: "lazy"`, what its Cues name, at once; of a file without
   * Cues and of a transport stream, nothing until `index` has read it.
   */
  keyTimes(trackId) {
    let place;
    try {
      place = this.#place(trackId);
    } catch (error) {
      return Promise.reject(error);
    }
    return this.#queue(async () => {
      const track = this.tracks.find((held) => held.id === trackId);
      if (!this.indexComplete) {
        const answer = await this.#backend.demuxCues(this.#handle, place);
        const bytes = answer.bytes;
        const pts = new Float64Array(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength));
        return { timescale: track.timescale, pts, complete: false };
      }
      const index = await this.#index(place, "keys");
      const pts = Float64Array.from(index.keyframes, (sample) => index.dts[sample] + index.ptsOffset[sample]);
      return { timescale: index.timescale, pts: pts.sort(), complete: true };
    });
  }

  /**
   * Packets of track `trackId` from the key frame shown last at or before
   * `ticks` (the track's timescale; the first key frame where none is),
   * at most `count`, in decode order: `{ sample, pts, duration, flags,
   * data }` each. A Matroska or WebM file opened with `index: "lazy"`
   * whose Cues name key frames of the track is read from the cluster
   * they point at, without the index: `sample` is then `null`, `flags`
   * what the packet alone says, and `duration` `null` where its block
   * states none. Any other file is read by its index (`index` first).
   */
  readAt(trackId, ticks, count) {
    let place;
    try {
      place = this.#place(trackId);
    } catch (error) {
      return Promise.reject(error);
    }
    if (!Number.isFinite(ticks) || !Number.isInteger(count) || count < 0) {
      return Promise.reject(new RangeError("ticks must be a number and count a whole number, not negative"));
    }
    return this.#queue(async () => {
      const backend = this.#backend;
      const handle = this.#handle;
      const cued = !this.indexComplete && (await backend.demuxCues(handle, place)).bytes.byteLength > 0;
      if (cued) {
        const packets = [];
        const answer = await demuxRounds(backend, handle, this.#again,
          () => backend.demuxFetchFrom(handle, place, ticks, count));
        for (const packet of fetchedPackets(answer.bytes)) {
          packets.push({ sample: null, ...packet });
        }
        return packets;
      }
      const index = await this.#index(place, "keys");
      let from = index.keyframes.length ? index.keyframes[0] : 0;
      for (const sample of index.keyframes) {
        if (index.dts[sample] + index.ptsOffset[sample] <= ticks) {
          from = sample;
        }
      }
      return { index, from };
    }).then(async (found) => {
      if (Array.isArray(found)) {
        return found;
      }
      const { index, from } = found;
      const packets = await this.read(trackId, from, count);
      return packets.map(({ sample, data }) => ({
        sample,
        pts: index.dts[sample] + index.ptsOffset[sample],
        duration: index.duration[sample],
        flags: index.flags[sample],
        data,
      }));
    });
  }

  /**
   * The cues of subtitle track `trackId`, in order of their start:
   * `{ startUs, endUs, text, markup, id, settings }` each, on the movie's
   * clock. `text` is plain; `markup` the same with its bold, italic,
   * underlined and coloured parts, as WebVTT cue text; `id` and `settings`
   * are WebVTT's and empty from other tracks. Timed text (`tx3g`), WebVTT,
   * SubRip and, for their text, SubStation Alpha tracks are read;
   * subtitles that are pictures are refused. What `Muxer.addCues` takes.
   */
  async cues(trackId) {
    const place = this.#place(trackId);
    const track = this.tracks.find((held) => held.id === trackId);
    if (track.kind !== "subtitle") {
      throw new DemuxError({ code: "codec-unsupported", codec: track.codec, message: `track ${trackId} is ${track.kind}, not subtitles` });
    }
    const index = await this.index(trackId, { flags: "container" });
    // The edit list: what the track waits for, and what of it is shown.
    let gap = 0;
    let end = Infinity;
    for (const { mediaTicks, durationTicks } of track.edits) {
      if (mediaTicks >= 0) {
        end = durationTicks > 0 ? durationTicks : Infinity;
        break;
      }
      gap += durationTicks;
    }
    const packets = await this.read(trackId, 0, index.count);
    const size = packets.reduce((sum, { data }) => sum + data.length, 0);
    const bytes = new Uint8Array(4 + 20 * packets.length + size);
    const table = new DataView(bytes.buffer);
    table.setUint32(0, packets.length, true);
    const time = (ticks) => Math.round((Math.min(Math.max(ticks, 0), end) + gap) * 1e6 / index.timescale);
    let at = 4 + 20 * packets.length;
    packets.forEach(({ sample, data }, number) => {
      const start = index.dts[sample] + index.ptsOffset[sample] - index.startTicks;
      const row = 4 + 20 * number;
      table.setFloat64(row, time(start), true);
      table.setFloat64(row + 8, time(start + index.duration[sample]), true);
      table.setUint32(row + 16, data.length, true);
      bytes.set(data, at);
      at += data.length;
    });
    const answer = await this.#queue(() => {
      this.#place(trackId);
      return this.#backend.demuxText(this.#handle, place, bytes);
    });
    if (answer.code !== 0) {
      throw new DemuxError({ code: "codec-unsupported", codec: track.codec, message: answer.message });
    }
    return cuesFrom(answer.bytes);
  }

  /** Lets the module's copy of the index go. The indexes and packets already given stay the caller's. */
  close() {
    if (!this.#closed) {
      this.#closed = true;
      const closing = this.#backend.demuxClose(this.#handle);
      if (closing instanceof Promise) {
        closing.catch(() => {});
      }
    }
  }
}

/** Opens a media file for its packets; see `Sublime.openDemuxer`. */
export async function openDemuxer(backend, source, options = {}) {
  const isBlob = typeof Blob !== "undefined" && source instanceof Blob;
  if (!isBlob && (!source || typeof source.read !== "function" || !(source.size >= 0))) {
    throw new TypeError("the source must be a Blob, a File, or { size, read(offset, length) }");
  }
  const { onIndexProgress, index = "full" } = options;
  if (index !== "full" && index !== "lazy") {
    throw new TypeError('index must be "full" or "lazy"');
  }
  const size = source.size;
  const read = readingAhead(source);
  const opened = await backend.demuxOpen(size);
  if (opened.handle < 0) {
    throw demuxFailure(opened.message);
  }
  let described;
  try {
    let furthest = 0;
    const reached = onIndexProgress
      ? (end) => {
        furthest = Math.max(furthest, Math.min(end, size));
        onIndexProgress(furthest, size);
      }
      : null;
    const handle = opened.handle;
    let answer = await demuxRounds(backend, handle, read, () => backend.demuxAdvance(handle), reached);
    described = JSON.parse(answer.message);
    if (!described.indexComplete && index === "full") {
      // A file without an index of its own: read through, once.
      answer = await demuxRounds(backend, handle, read, () => backend.demuxScan(handle, -1, 0), reached);
      described = JSON.parse(answer.message);
    }
  } catch (error) {
    await backend.demuxClose(opened.handle);
    throw error;
  }
  if (described.indexComplete) {
    onIndexProgress?.(size, size);
  }
  return new Demuxer(backend, opened.handle, source, read, described, onIndexProgress);
}

const MIME = {
  mp4: "video/mp4",
  mov: "video/quicktime",
  m4a: "audio/mp4",
  webm: "video/webm",
  mkv: "video/x-matroska",
  ogg: "audio/ogg",
  opus: "audio/ogg",
  flac: "audio/flac",
};

/** The media calls on a module's exports: what both loaders' backends are made of. */
export function exportsBackend(getExports) {
  const text = (pointer, length) => new TextDecoder().decode(
    new Uint8Array(getExports().memory.buffer, pointer >>> 0, length >>> 0),
  );
  const copy = (pointer, length) => new Uint8Array(getExports().memory.buffer, pointer >>> 0, length >>> 0).slice();
  const place = (bytes) => {
    const exports = getExports();
    const pointer = exports.alloc(bytes.length) >>> 0;
    new Uint8Array(exports.memory.buffer, pointer, bytes.length).set(bytes);
    return pointer;
  };
  const message = () => text(getExports().message_ptr(), getExports().message_len());
  const encode = (string) => new TextEncoder().encode(string);
  /** Calls export `name` with a text and bytes. */
  const paired = (name, string, bytes) => {
    const exports = getExports();
    const given = encode(string);
    const pointer = place(given);
    const bytesPointer = place(bytes);
    const code = exports[name](pointer, given.length, bytesPointer, bytes.length);
    exports.dealloc(bytesPointer, bytes.length);
    exports.dealloc(pointer, given.length);
    return code;
  };
  return {
    asynchronous: false,
    planBegin: (length) => getExports().file_begin(length),
    planEnd: () => getExports().file_end(),
    planFeed: (offset, bytes) => {
      // The module takes the buffer over.
      const code = getExports().file_feed(offset, place(bytes), bytes.length);
      return { code, message: code ? message() : "" };
    },
    planInfo: () => {
      const exports = getExports();
      const code = exports.file_info();
      return { code, message: message(), aux: text(exports.aux_ptr(), exports.aux_len()) };
    },
    planRun: (from, to, optionText) => {
      const exports = getExports();
      const parts = [encode(from), encode(to), encode(optionText)];
      const pointers = parts.map(place);
      const code = exports.file_plan(
        pointers[0], parts[0].length, pointers[1], parts[1].length, pointers[2], parts[2].length,
      );
      parts.forEach((part, index) => exports.dealloc(pointers[index], part.length));
      return {
        code,
        message: message(),
        aux: text(exports.aux_ptr(), exports.aux_len()),
        bytes: code === NEED ? new Uint8Array(0) : copy(exports.output_ptr(), exports.output_len()),
        warnings: text(exports.warnings_ptr(), exports.warnings_len()),
        report: text(exports.report_ptr(), exports.report_len()),
      };
    },
    planStream: (from, to, optionText, keep, least) => {
      const exports = getExports();
      const parts = [encode(from), encode(to), encode(optionText)];
      const pointers = parts.map(place);
      const code = exports.file_stream(
        pointers[0], parts[0].length, pointers[1], parts[1].length, pointers[2], parts[2].length, keep, least,
      );
      parts.forEach((part, index) => exports.dealloc(pointers[index], part.length));
      return {
        code,
        message: message(),
        aux: text(exports.aux_ptr(), exports.aux_len()),
        bytes: copy(exports.output_ptr(), exports.output_len()),
        warnings: text(exports.warnings_ptr(), exports.warnings_len()),
        report: text(exports.report_ptr(), exports.report_len()),
      };
    },
    muxOpen: (optionText) => {
      const exports = getExports();
      const bytes = encode(optionText);
      const pointer = place(bytes);
      const handle = exports.mux_open(pointer, bytes.length);
      exports.dealloc(pointer, bytes.length);
      return { handle, message: handle < 0 ? message() : "" };
    },
    muxTrack: (handle, optionText, description) => {
      const exports = getExports();
      const bytes = encode(optionText);
      const pointer = place(bytes);
      const descriptionPointer = place(description);
      const track = exports.mux_track(handle, pointer, bytes.length, descriptionPointer, description.length);
      exports.dealloc(descriptionPointer, description.length);
      exports.dealloc(pointer, bytes.length);
      return { track, message: track < 0 ? message() : "" };
    },
    muxChunks: (handle, chunks) => {
      const exports = getExports();
      const outputs = [];
      for (const chunk of chunks) {
        if (chunk.use !== undefined && exports.mux_use(handle, chunk.track, chunk.use) !== 0) {
          return { code: 1, message: message(), outputs };
        }
        const pointer = chunk.data ? place(chunk.data) : 0;
        const length = chunk.data ? chunk.data.length : 0;
        const code = exports.mux_chunk(
          handle, chunk.track, pointer, length, chunk.size, chunk.timestamp, chunk.decode, chunk.duration, chunk.key,
        );
        if (chunk.data) {
          exports.dealloc(pointer, length);
        }
        const produced = exports.output_len() >>> 0;
        outputs.push(produced ? copy(exports.output_ptr(), produced) : new Uint8Array(0));
        if (code !== 0) {
          return { code, message: message(), outputs };
        }
      }
      return { code: 0, message: "", outputs };
    },
    muxSubtitles: (handle, optionText) => {
      const exports = getExports();
      const bytes = encode(optionText);
      const pointer = place(bytes);
      const track = exports.mux_subtitles(handle, pointer, bytes.length);
      exports.dealloc(pointer, bytes.length);
      return { track, message: track < 0 ? message() : "" };
    },
    muxCues: (handle, track, bytes) => {
      const exports = getExports();
      const pointer = place(bytes);
      const code = exports.mux_cues(handle, track, pointer, bytes.length);
      exports.dealloc(pointer, bytes.length);
      return { code, message: code ? message() : "" };
    },
    demuxText: (handle, track, bytes) => {
      const exports = getExports();
      const pointer = place(bytes);
      const code = exports.demux_text(handle, track, pointer, bytes.length);
      exports.dealloc(pointer, bytes.length);
      return { code, message: code ? message() : "", bytes: code ? null : copy(exports.output_ptr(), exports.output_len()) };
    },
    muxDescription: (handle, track, optionText, description) => {
      const exports = getExports();
      const bytes = encode(optionText);
      const pointer = place(bytes);
      const descriptionPointer = place(description);
      const number = exports.mux_description(handle, track, pointer, bytes.length, descriptionPointer, description.length);
      exports.dealloc(descriptionPointer, description.length);
      exports.dealloc(pointer, bytes.length);
      return { number, message: number < 0 ? message() : "" };
    },
    muxCover: (handle, bytes) => {
      const exports = getExports();
      const pointer = place(bytes);
      const code = exports.mux_cover(handle, pointer, bytes.length);
      exports.dealloc(pointer, bytes.length);
      return { code, message: code ? message() : "" };
    },
    videoConfig: (codec, description) => ({ code: paired("video_config", codec, description), message: message() }),
    videoDescription: (codec, frame) => {
      const exports = getExports();
      const code = paired("video_description", codec, frame);
      return { code, message: code ? message() : "", bytes: code ? null : copy(exports.output_ptr(), exports.output_len()) };
    },
    muxFinish: (handle) => {
      const exports = getExports();
      const code = exports.mux_finish(handle);
      return {
        code,
        message: code ? message() : "",
        aux: text(exports.aux_ptr(), exports.aux_len()),
        bytes: copy(exports.output_ptr(), exports.output_len()),
        warnings: text(exports.warnings_ptr(), exports.warnings_len()),
      };
    },
    muxPadding: (handle, track, padding) => {
      const code = getExports().mux_padding(handle, track, padding);
      return { code, message: code ? message() : "" };
    },
    muxClose: (handle) => getExports().mux_close(handle),
    demuxOpen: (length) => {
      const handle = getExports().demux_open(length);
      return { handle, message: handle < 0 ? message() : "" };
    },
    demuxFeed: (handle, offset, bytes) => {
      // The module takes the buffer over.
      const code = getExports().demux_feed(handle, offset, place(bytes), bytes.length);
      return { code, message: code ? message() : "" };
    },
    demuxAdvance: (handle) => {
      const exports = getExports();
      const code = exports.demux_advance(handle);
      return { code, message: message(), aux: code === NEED ? text(exports.aux_ptr(), exports.aux_len()) : "" };
    },
    demuxVerify: (handle, track, level) => {
      const exports = getExports();
      const code = exports.demux_verify(handle, track, level);
      return { code, message: message(), aux: code === NEED ? text(exports.aux_ptr(), exports.aux_len()) : "" };
    },
    demuxIndex: (handle, track) => {
      const exports = getExports();
      const code = exports.demux_index(handle, track);
      return { code, message: message(), bytes: code ? new Uint8Array(0) : copy(exports.output_ptr(), exports.output_len()) };
    },
    demuxRanges: (handle, track, first, count) => {
      const exports = getExports();
      const found = exports.demux_ranges(handle, track, first, count) >>> 0;
      return { bytes: copy(exports.output_ptr(), found * 12) };
    },
    demuxScan: (handle, track, samples) => {
      const exports = getExports();
      const code = exports.demux_scan(handle, track, samples);
      return { code, message: message(), aux: code === NEED ? text(exports.aux_ptr(), exports.aux_len()) : "" };
    },
    demuxFetch: (handle, track, first, count) => {
      const exports = getExports();
      const code = exports.demux_fetch(handle, track, first, count);
      return {
        code,
        message: message(),
        aux: code === NEED ? text(exports.aux_ptr(), exports.aux_len()) : "",
        bytes: code ? new Uint8Array(0) : copy(exports.output_ptr(), exports.output_len()),
      };
    },
    demuxFetchFrom: (handle, track, ticks, count) => {
      const exports = getExports();
      const code = exports.demux_fetch_from(handle, track, ticks, count);
      return {
        code,
        message: message(),
        aux: code === NEED ? text(exports.aux_ptr(), exports.aux_len()) : "",
        bytes: code ? new Uint8Array(0) : copy(exports.output_ptr(), exports.output_len()),
      };
    },
    demuxCues: (handle, track) => {
      const exports = getExports();
      const found = exports.demux_cues(handle, track) >>> 0;
      return { bytes: copy(exports.output_ptr(), found * 8) };
    },
    demuxClose: (handle) => getExports().demux_close(handle),
  };
}
