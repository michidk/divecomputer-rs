import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
import {legacy,modern,u24} from "./support/ostc.js";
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
