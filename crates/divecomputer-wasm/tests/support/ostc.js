// Specification-derived synthetic records, not device captures.
export function legacy(version) {
  const size=version===0x20?47:version===0x21?57:256;
  const raw=new Uint8Array(size+7),view=new DataView(raw.buffer);
  raw.set([0xfa,0xfa]);raw[version===0x22?8:2]=version;
  raw.set([11,29,26,12,34],version===0x22?9:3);
  const base=version===0x22?14:8;
  view.setUint16(base,3000,true);raw.set([2,0,3],base+2);view.setInt16(base+5,-50,true);view.setUint16(base+7,1013,true);
  if(version===0x22) {for(const at of [25,27,29])raw[at]=21;raw[51]=1;raw[52]=42;raw.set([0xfb,0xfb],254);}
  else {for(let slot=0;slot<5;slot++)raw[19+slot*2]=21;if(version===0x21){raw[51]=4;raw[53]=31;raw.set([0xfb,0xfb],55);}}
  raw.set([1,2,94],31);raw[36]=10;raw[38]=0x21;raw[43]=100;
  if(version!==0x20){view.setUint16(45,1500,true);view.setUint16(47,125,true);raw[49]=30;raw[50]=80;}
  raw.set([100,0,2,0,160,0xfd,0xfd],size);return raw;
}
export function u24(raw,at,value){raw.set([value&255,value>>>8&255,value>>>16&255],at);}
export function modern(ostc4) {
  const raw=new Uint8Array(271),view=new DataView(raw.buffer);
  raw.set([0xfa,0xfa]);raw[8]=0x24;raw.set([26,11,29,12,34],12);view.setUint16(17,3000,true);
  raw.set([2,0,3],19);view.setInt16(22,-50,true);view.setUint16(24,1013,true);raw.set([21,0,0,1],28);
  raw.set(ostc4?[0x10,0x09]:[3,94],48);raw[52]=10;view.setUint16(73,1500,true);view.setUint16(75,125,true);
  raw.set([30,80,1,42],77);raw[243]=3;raw.set([0xfb,0xfb],254);
  raw.set([0,0,0,10,1,1,2,1,100,0,2,0,160,0xfd,0xfd],256);u24(raw,9,18);u24(raw,256,ostc4?15:18);return raw;
}
