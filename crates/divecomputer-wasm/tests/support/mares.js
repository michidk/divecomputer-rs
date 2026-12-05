// Specification-derived binary-memory record, not captured hardware data.
export function memoryRecord() {
  const data=new Uint8Array(416),view=new DataView(data.buffer),h=324;
  view.setUint32(0,data.length,true);
  for(const [offset,value] of [[2,40],[4,250],[6,12],[8,30],[10,5],[12,3],[14,124],[16,1<<10]])view.setUint16(h+offset,value,true);
  for(let i=0;i<40;i++){view.setUint16(4+i*8,250,true);view.setUint16(6+i*8,180,true);}
  return data;
}
