import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup,crc3740} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const le32=(n)=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
function goaFrame(command,payload=[]) {
  const body=[payload.length,command,...payload],crc=crc3740(body,0);
  return [0xaa,0xaa,0xaa,...body,crc&255,crc>>>8,0x55];
}
function goaRecord() {
  const raw=new Uint8Array(84);
  raw[0]=7;raw[2]=4;raw.set([0xe8,7,3,15,10,20],4);raw[10]=1;raw[18]=21;
  raw.set([0xf5,3],23);
  new DataView(raw.buffer).setUint16(80,crc3740(raw.slice(0,80)),true);
  new DataView(raw.buffer).setUint16(82,123<<2,true);
  return raw;
}
test("Goa cable preserves index entry and firmware context through raw backup and export",async()=> {
  const raw=goaRecord(); const entry=new Uint8Array(15);entry[0]=7;entry.set(raw.slice(4,10),3);
  const port=new Port();let bulkState=0;let quit=false;
  const bulk=(payload)=> {
    const block=new Uint8Array(512);new DataView(block.buffer).setUint16(0,payload.length,true);block.set(payload,2);
    const crc=crc3740(block,0);
    port.push([...goaFrame(0x21),1,0,255,...block,crc&255,crc>>>8]);bulkState=1;
  };
  port.exchange=(request)=> {
    if(request.length===1 && request[0]===6) {
      if(bulkState===1) {port.push([4]);bulkState=2;} else {expect(bulkState).toBe(2);bulkState=0;}
      return;
    }
    const command=request[4];
    expect(Array.from(request)).toEqual(goaFrame(command,Array.from(request.slice(5,-3))));
    switch(command) {
      case 0:port.push(goaFrame(0,[0x12,0x34,0x56,0x78,2,200,0,0,0]));break;
      case 0x23:bulk(entry);break;
      case 0x22:expect(Array.from(request.slice(5,-3))).toEqual([7,0]);bulk(raw);break;
      case 0x1d:quit=true;port.push(goaFrame(0x21));break;
      default:throw new Error("unexpected Goa command");
    }
  };
  const result=await downloadSerialDevice(port,{family:"cressi-goa"},null,null);
  expect(result).toMatchObject({modelCode:2,serial:String(0x78563412),firmware:"200"});
  expect(result.parserContext.identity).toEqual([0x12,0x34,0x56,0x78,2,200,0,0,0,4,0]);
  expect(result.dives).toHaveLength(1);
  expect(result.dives[0].data).toEqual(Uint8Array.from([...entry,...raw]));
  expect(result.dives[0].parseError).toBeUndefined();
  expect(result.dives[0].dive.samples[0].depth).toBe(12.3);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([result.dives[0].data],result)).dives).toHaveLength(1);
  expect(quit).toBe(true);expect(port.events.at(-1)).toEqual(["close"]);
  const bad=result.dives[0].data.slice();bad[0]^=1;
  expect(()=>parseDeviceDive(bad,result)).toThrow("identity mismatch");
});

function ratioFrame(payload) {
  const bytes=[0x55,payload.length,...payload],crc=crc3740(bytes);
  return [...bytes,crc>>>8,crc&255];
}
test("Ratio serial route saves the firmware used by its parser",async()=> {
  const firmware=40000000,identity=[0x60,0,...le32(firmware),...le32(12345),...new Array(16).fill(0)];
  const header=new Uint8Array(54);header.set(le32(500000000),7);header.set([0x10,0x27],11);header.set(le32(firmware),42);header[48]=30;
  const script=[[[0x11,0xed],identity],[[0x78,0x8d],[1,0,1,0]],[[0x79,1,0],Array.from(header)]];
  const port=new Port();port.exchange=(request)=> {
    const [expected,reply]=script.shift();expect(Array.from(request)).toEqual(ratioFrame(expected));port.push(ratioFrame([expected[0],...reply,6]));
  };
  const result=await downloadSerialDevice(port,{family:"divesystem-idive",modelCode:0x21},null,null);
  expect(script).toHaveLength(0);expect(result.modelCode).toBe(0x60);
  expect(result.parserContext).toEqual({family:"divesystem-idive",firmware});
  expect(result.dives[0].parseError).toBeUndefined();
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(port.events.at(-1)).toEqual(["close"]);
});

function seacRecord() {
  const data=new Uint8Array(192),view=new DataView(data.buffer);
  for(const [index,kind] of [0xcf,0xc0,0xaa].entries()) {view.setUint32(index*64,1,true);data[index*64+61]=kind;}
  data.set([24,23,30,0,12,6,24],10);data[0x26]=1;
  view.setUint32(0x44,1,true);view.setUint16(0x62,2000,true);view.setUint32(0x64,10,true);
  view.setUint32(132,10,true);view.setUint16(136,2000,true);view.setUint16(138,2000,true);data[140]=21;
  view.setUint16(146,60,true);view.setUint16(148,200,true);data[187]=85;data[188]=30;
  for(let at=0;at<192;at+=64)view.setUint16(at+62,crc3740(data.slice(at,at+62)),false);
  return data;
}
for(const model of [1,2,16])test(`Seac serial model ${model} downloads a wrapping profile`,async()=> {
  const begin=model===16?0xa0000:0x10000,end=model===16?0x400000:0x200000,start=end-64;
  const raw=seacRecord(),port=new Port();const base=model===16?0x1850:0x1840;
  const be32=(value)=>[value>>>24&255,value>>>16&255,value>>>8&255,value&255];
  port.exchange=(request)=> {
    if(request.length===1) {expect(request[0]).toBe(0x61);return;}
    expect(crc3740(request)).toBe(0);
    const command=request[3]<<8|request[4];let payload;
    if(command===0x1833) {payload=new Uint8Array(256);payload.set(le32(model),4);payload.set(le32(123456),16);}
    else if(command===0x1834) {payload=new Uint8Array(256);payload.set(le32(42),model===16?20:28);}
    else if(command===base)payload=[...be32(1),...be32(1)];
    else if(command===base+1)payload=be32(start);
    else {
      expect(command).toBe(base+2);const view=new DataView(request.buffer,request.byteOffset,request.byteLength),at=view.getUint32(5,false),size=view.getUint32(9,false);
      expect(at).toBeGreaterThanOrEqual(begin);expect(at+size).toBeLessThanOrEqual(end);
      payload=new Uint8Array(model===16?size:2048).fill(255);
      for(let i=0;i<size;i++){const offset=(at+i>=start)?at+i-start:end-start+at+i-begin;if(offset<raw.length)payload[i]=raw[offset];}
    }
    const response=[0x55,(payload.length+7)>>>8,(payload.length+7)&255,command>>>8,command&255,...payload,9],crc=crc3740(response);
    port.push([...response,crc>>>8,crc&255]);
  };
  const result=await downloadSerialDevice(port,{family:"seac-screen"},null,null);
  expect(result).toMatchObject({modelCode:model,serial:"123456",firmware:"42"});
  expect(result.dives).toHaveLength(1);expect(result.dives[0].parseError).toBeUndefined();
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(port.events.at(-1)).toEqual(["close"]);
});
