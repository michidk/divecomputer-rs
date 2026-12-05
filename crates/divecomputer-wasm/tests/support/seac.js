import {crc3740} from "./serial.js";
// Specification-derived records, not captured device traffic.
export function seacRecord() {
  const data=new Uint8Array(192),view=new DataView(data.buffer);
  for(const [index,kind] of [0xcf,0xc0,0xaa].entries()) {view.setUint32(index*64,1,true);data[index*64+61]=kind;}
  data.set([24,23,30,0,12,6,24],10);data[0x26]=1;
  view.setUint32(0x44,1,true);view.setUint16(0x62,2000,true);view.setUint32(0x64,10,true);
  view.setUint32(132,10,true);view.setUint16(136,2000,true);view.setUint16(138,2000,true);data[140]=21;
  view.setUint16(146,60,true);view.setUint16(148,200,true);data[187]=85;data[188]=30;
  for(let at=0;at<192;at+=64)view.setUint16(at+62,crc3740(data.slice(at,at+62)),false);
  return data;
}
