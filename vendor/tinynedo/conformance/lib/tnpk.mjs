/**
 * TNPK: the tiny record container shared by every conformance runner.
 *
 *   "TNPK" | u32 version (=1) | u32 record_count
 *   per record:
 *     u32 name_len | name (utf-8, zero-padded to 4 bytes)
 *     u32 dtype (0 = f32, 1 = u32, 2 = u8) | u32 count
 *     data (little-endian, zero-padded to 4 bytes)
 *
 * Scene packs (inputs) and result files (outputs) both use it, so a new backend
 * only needs ~60 lines of reader/writer code and no JSON parser.
 */
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname } from "node:path";

export const DTYPE = { f32: 0, u32: 1, u8: 2 };
const pad4 = (n) => (n + 3) & ~3;

function dtypeOf(arr) {
  if (arr instanceof Float32Array) return DTYPE.f32;
  if (arr instanceof Uint32Array) return DTYPE.u32;
  if (arr instanceof Uint8Array) return DTYPE.u8;
  throw new Error(`TNPK: unsupported array type ${arr?.constructor?.name}`);
}

/** @param {Map<string, Float32Array|Uint32Array|Uint8Array>|Record<string, any>} records */
export function encodeTnpk(records) {
  const entries = records instanceof Map ? [...records.entries()] : Object.entries(records);
  const enc = new TextEncoder();
  const parts = entries.map(([name, arr]) => {
    const nameBytes = enc.encode(name);
    const dataBytes = new Uint8Array(arr.buffer, arr.byteOffset, arr.byteLength);
    return { nameBytes, dtype: dtypeOf(arr), count: arr.length, dataBytes };
  });
  let size = 12;
  for (const p of parts) size += 4 + pad4(p.nameBytes.length) + 8 + pad4(p.dataBytes.length);
  const out = new Uint8Array(size);
  const dv = new DataView(out.buffer);
  out.set(enc.encode("TNPK"), 0);
  dv.setUint32(4, 1, true);
  dv.setUint32(8, parts.length, true);
  let off = 12;
  for (const p of parts) {
    dv.setUint32(off, p.nameBytes.length, true); off += 4;
    out.set(p.nameBytes, off); off += pad4(p.nameBytes.length);
    dv.setUint32(off, p.dtype, true); off += 4;
    dv.setUint32(off, p.count, true); off += 4;
    out.set(p.dataBytes, off); off += pad4(p.dataBytes.length);
  }
  return out;
}

/** @returns {Map<string, Float32Array|Uint32Array|Uint8Array>} */
export function decodeTnpk(bytes) {
  // Re-wrap as a plain Uint8Array: a Node Buffer's .slice() returns a view, not a copy.
  const u8 = ArrayBuffer.isView(bytes)
    ? new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength)
    : new Uint8Array(bytes);
  const dv = new DataView(u8.buffer, u8.byteOffset, u8.byteLength);
  if (u8.byteLength < 12 || new TextDecoder().decode(u8.subarray(0, 4)) !== "TNPK") {
    throw new Error("TNPK: bad magic");
  }
  if (dv.getUint32(4, true) !== 1) throw new Error("TNPK: unsupported version");
  const n = dv.getUint32(8, true);
  const out = new Map();
  const dec = new TextDecoder();
  let off = 12;
  const need = (len) => {
    if (off + len > u8.byteLength) throw new Error("TNPK: truncated file");
  };
  for (let r = 0; r < n; r++) {
    need(4);
    const nameLen = dv.getUint32(off, true); off += 4;
    need(pad4(nameLen) + 8);
    const name = dec.decode(u8.subarray(off, off + nameLen)); off += pad4(nameLen);
    const dtype = dv.getUint32(off, true); off += 4;
    const count = dv.getUint32(off, true); off += 4;
    const elem = dtype === DTYPE.u8 ? 1 : 4;
    const byteLen = count * elem;
    need(pad4(byteLen));
    // Copy so the typed array is aligned and independent of the file buffer.
    const copy = u8.slice(off, off + byteLen);
    off += pad4(byteLen);
    if (dtype === DTYPE.f32) out.set(name, new Float32Array(copy.buffer));
    else if (dtype === DTYPE.u32) out.set(name, new Uint32Array(copy.buffer));
    else if (dtype === DTYPE.u8) out.set(name, copy);
    else throw new Error(`TNPK: unknown dtype ${dtype} for record ${name}`);
  }
  return out;
}

export function writeTnpk(path, records) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, encodeTnpk(records));
}

export function readTnpk(path) {
  return decodeTnpk(readFileSync(path));
}

export const textRecord = (s) => new TextEncoder().encode(String(s));

/** 64-bit FNV-1a of a byte array as [low, high] u32 words; ties a result file to its scene pack. */
export function fnv1a64Words(bytes) {
  let h = 0xcbf29ce484222325n;
  const prime = 0x100000001b3n, mask = 0xffffffffffffffffn;
  for (let i = 0; i < bytes.length; i++) h = ((h ^ BigInt(bytes[i])) * prime) & mask;
  return new Uint32Array([Number(h & 0xffffffffn), Number(h >> 32n)]);
}
