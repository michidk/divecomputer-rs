import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
function legacy(version) {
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
function u24(raw,at,value){raw.set([value&255,value>>>8&255,value>>>16&255],at);}
function modern(ostc4) {
  const raw=new Uint8Array(271),view=new DataView(raw.buffer);
  raw.set([0xfa,0xfa]);raw[8]=0x24;raw.set([26,11,29,12,34],12);view.setUint16(17,3000,true);
  raw.set([2,0,3],19);view.setInt16(22,-50,true);view.setUint16(24,1013,true);raw.set([21,0,0,1],28);
  raw.set(ostc4?[0x10,0x09]:[3,94],48);raw[52]=10;view.setUint16(73,1500,true);view.setUint16(75,125,true);
  raw.set([30,80,1,42],77);raw[243]=3;raw.set([0xfb,0xfb],254);
  raw.set([0,0,0,10,1,1,2,1,100,0,2,0,160,0xfd,0xfd],256);u24(raw,9,18);u24(raw,256,ostc4?15:18);return raw;
}
const options={datePolicy:"total-rounded-minutes"};
for(const version of [0x20,0x21])test(`OSTC legacy ${version.toString(16)} retains date interpretation`,async()=> {
  const record=legacy(version),image=new Uint8Array(266+65536);image.set([0xaa,0xaa,0xaa,0xaa,0xaa,0x55,0xd2,4]);image.set([2,0x5e],264);image.set(record,image.length-record.length);
  const port=new Port();port.exchange=(request)=>{expect(Array.from(request)).toEqual([0x61]);port.push(image);};
  const result=await downloadSerialDevice(port,{family:"hw-ostc-legacy",parserContext:{family:"hw-ostc-legacy",options}},null,null);
  expect(result.serial).toBe("1234");expect(result.dives).toHaveLength(1);expect(result.dives[0].parseError).toBeUndefined();
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(result.dives[0].dive.samples[0].depth).toBe(1);
  expect(port.events.at(-1)).toEqual(["close"]);
  expect(()=>parseDeviceDive(record,{...result,parserContext:{family:"hw-ostc-legacy",options:{}}})).toThrow("date");
});
for(const generation of ["hw-os","ostc4-or5","frog"])test(`OSTC ${generation} uses its distinct download framing`,async()=> {
  const frog=generation==="frog",record=frog?legacy(0x22):modern(generation==="ostc4-or5");
  const script=[];
  if(frog) {
    const id=new Uint8Array(17);id.set([0xd2,4]);
    const header=record.slice(0,256);u24(header,2,100);u24(header,5,100+6+record.length-256);
    const table=new Uint8Array(65536).fill(255);table.set(header,7*256);
    script.push([[0xbb],[0x4d]],[[0x69],[0x69,...id,0x4d]],[[0x61],[...table,0x4d]],[[0x66],[0x66]],[[7],[...header,...record.slice(256),0x4d]],[[255],[255]]);
  } else {
    const id=new Uint8Array(64);id.set([0x39,0x30,3,94]);
    const compact=new Uint8Array(16);compact.set(record.slice(9,12));compact.set(record.slice(12,22),3);compact.set(record.slice(80,82),13);compact[15]=record[8];
    const table=new Uint8Array(4096).fill(255);table.set(compact,7*16);
    const fixed=(command,data)=>script.push([[command],[command,...data,0x4d]]);
    fixed(0xbb,[]);fixed(0x60,generation==="ostc4-or5"?[0,0x3b,0,0,0x43]:[0,0x13,0,2,0]);fixed(0x69,id);fixed(0x6d,table);
    script.push([[0x66],[0x66]],[[7],[...record,0x4d]],[[255],[255]]);
  }
  const port=new Port();port.exchange=(request)=>{const [expected,reply]=script.shift();expect(Array.from(request)).toEqual(expected);port.push(reply);};
  const result=await downloadSerialDevice(port,{family:"hw-ostc3",parserContext:{family:"hw-ostc3",generation,options}},null,null);
  expect(script).toHaveLength(0);expect(result.serial).toBe(frog?"1234":"12345");expect(result.dives).toHaveLength(1);
  expect(result.dives[0].parseError).toBeUndefined();expect(result.dives[0].dive.samples[0].depth).toBe(1);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(port.events.at(-1)).toEqual(["close"]);
});
