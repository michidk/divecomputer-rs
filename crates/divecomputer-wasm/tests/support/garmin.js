// Specification-derived FIT fixtures, not device captures.
export const le16 = value => [value & 255, value >>> 8 & 255];
export const le32 = value => [...le16(value), ...le16(value >>> 16)];
export function crc(bytes) { let value = 0; for (const byte of bytes) { value ^= byte; for (let bit = 0; bit < 8; bit++) value = value >>> 1 ^ (value & 1 ? 0xa001 : 0); } return value; }
export function fitFile(records) {
  const bytes = [12,0x20,0x54,8,...le32(records.length),46,70,73,84,...records];
  return Uint8Array.from([...bytes,...le16(crc(bytes))]);
}
export function apneaFit() {
  const records = [], start = 0x40bda520;
  function message(kind, fields) {
    records.push(0x40,0,0,...le16(kind),fields.length);
    for (const [id, base, bytes] of fields) records.push(id,bytes.length,base);
    records.push(0); for (const [, , bytes] of fields) records.push(...bytes);
  }
  const u32 = (id, value) => [id,0x86,le32(value)], u16 = (id, value) => [id,0x84,le16(value)];
  message(18,[u32(2,start),[5,0,[53]],[6,0,[56]],u32(7,99000),u32(156,999)]);
  for (const [seconds, depth] of [[0,0],[10,1000],[15,12000],[20,0],[25,0],[30,1000],[35,17000],[40,0],[45,0]]) {
    message(20,[u32(253,start+seconds),u32(92,depth)]);
  }
  for (const [index, seconds, depth] of [[0,10,12000],[1,30,17000]]) {
    message(19,[u16(254,index),u32(2,start+seconds),u32(253,start+seconds+10),u32(7,10000)]);
    message(268,[u16(0,19),u16(1,index),u32(10,41+index),u32(3,depth),u32(11,10000)]);
  }
  message(268,[u16(0,18),u16(1,0),u32(10,999),u32(3,99000),u32(11,99000)]);
  message(34,[u32(253,start+45),u32(5,start+45+3600)]);
  return fitFile(records);
}
