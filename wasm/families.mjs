// The format families of the bundles, as src/families.rs lists them: for
// wasm/bundle.mjs and wasm/manifest.mjs. Keep the two lists alike.
// CARRIES is `Family::carries` there: a format of another family that a
// family converts too (media copies a FLAC file's frames into and out of
// its containers, with no FLAC codec), so a bundle with either lists it.
export const FAMILIES = {
  data: ["csv", "tsv", "json", "jsonl", "yaml", "toml", "xml", "ini", "msgpack", "cbor", "plist", "bplist"],
  "data-extra": ["sqlite", "npy", "npz", "vcf", "ics"],
  spreadsheets: ["xlsx", "ods"],
  documents: ["markdown", "markdown-json", "html", "text", "docx", "odt", "rtf", "epub"],
  pdf: ["pdf"],
  "pdf-render": [],
  iwork: ["pages", "pages-json", "numbers"],
  images: ["png", "gif", "jpeg", "webp", "bmp", "tga", "qoi", "pbm", "pgm", "ppm", "pam", "ico", "cur", "tiff"],
  heic: ["heic"],
  svg: ["svg"],
  animation: ["apng"],
  audio: ["wav", "aiff", "flac", "mp3", "aac"],
  wma: ["wma"],
  media: ["mp4", "mov", "m4a", "3gp", "mkv", "webm", "ogg", "opus", "ts", "srt", "vtt", "ass"],
  game: ["z64", "v64", "n64"],
};
export const CARRIES = {
  media: ["flac"],
};
// The families a family turns on, as Cargo.toml's features do.
const TURNS_ON = {
  "data-extra": ["data"],
  heic: ["images"],
  svg: ["images"],
  animation: ["images"],
  "pdf-render": ["pdf", "images"],
  wma: ["audio", "media"],
};
/** Every family a build of the named ones has. */
export function familiesOf(named) {
  return [...new Set(named.flatMap((family) => [family, ...(TURNS_ON[family] ?? [])]))];
}
