import {crc3740} from "./serial.js";
// Specification-derived Goa record, not captured device traffic.
export function goaRecord() {
  const raw=new Uint8Array(84);
  raw[0]=7;raw[2]=4;raw.set([0xe8,7,3,15,10,20],4);raw[10]=1;raw[18]=21;
  raw.set([0xf5,3],23);
  new DataView(raw.buffer).setUint16(80,crc3740(raw.slice(0,80)),true);
  new DataView(raw.buffer).setUint16(82,123<<2,true);
  return raw;
}
