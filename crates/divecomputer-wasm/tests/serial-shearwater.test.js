// Specification-derived SLIP and upload simulations, not captured hardware sessions.
import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
function log() {
  const record=(kind,fields=[])=>{const r=new Uint8Array(32);r[0]=kind;for(const [at,bytes] of fields)r.set(bytes,at);return r;};
  const records=[
    record(0x10,[[1,[0xff,0,2,40,85,11,0x88,1,15,0,0,0x6a,0x47,0xa0,0x8d,0,70,0x82,0xa2,21]]]),
    record(0x11,[[16,[3,0x31]]]),record(0x12),record(0x13,[[1,[11,3,3,0xe8]]]),record(0x14,[[1,[6]],[16,[0x11,0,1]]]),record(0x15,[[23,[0x27,0x10]]]),
    record(1,[[1,[0,0x37,0,0,0,1,20,21,0,0,0x58,0x12,0,0x41]]]),
    record(0x20,[[1,[0xfe,0,2,0,0x42,0,0,28,15,0,0,0x6a,0x47,0xa0,0xa4]]]),record(0x21),record(0x22),record(0x23),record(0x24),
    record(255,[[1,[0xfd,0x12,0xab,0x34,0xcd]],[10,[0x92]],[13,[11]]]),
  ];return Uint8Array.from(records.flatMap(r=>Array.from(r)));
}
function compressed(raw) {
  const codes=[];let zeros=0;
  for(let i=0;i<raw.length;i++) {
    const value=raw[i]^(i<32?0:raw[i-32]);
    if(value===0 && zeros<255){zeros++;continue;}
    if(zeros){codes.push(zeros);zeros=0;}
    if(value===0)zeros=1;else codes.push(256|value);
  }
  if(zeros)codes.push(zeros);codes.push(0);while(codes.length%8)codes.push(0);
  const packed=[];for(let i=0;i<codes.length;i+=8){let bits=0n;for(const code of codes.slice(i,i+8))bits=bits<<9n|BigInt(code);for(let n=8;n>=0;n--)packed.push(Number(bits>>BigInt(n*8)&255n));}
  return Uint8Array.from(packed);
}
const slip=bytes=>Uint8Array.from([...bytes.flatMap(b=>b===0xc0?[0xdb,0xdc]:b===0xdb?[0xdb,0xdd]:[b]),0xc0]);
function simulated(code) {
  const port=new Port(),v2=code===14,raw=log(),fingerprint=raw.slice(12,16);let blocks=[],closed=false,requests=0;
  let memory;
  if(code===2){memory=new Uint8Array(0x20080).fill(255);const id=new Uint8Array(128);id.set([255,0xfd,0x12,0xab,0x34,0xcd]);id[10]=0x92;id[13]=2;memory.set(id,0x20000);const dive=new Uint8Array(384);dive.set([255,255,0,1]);dive.set(fingerprint,12);dive.fill(0x24,128,256);dive.set([255,0xfe,0,1],256);memory.set(dive);}
  const blockSize=144;
  port.exchange=request=> {
    const decoded=[];for(let i=0;i<request.length-1;i++){let b=request[i];if(b===0xdb){b=request[++i]===0xdc?0xc0:0xdb;}decoded.push(b);}
    expect(decoded.slice(0,2)).toEqual([255,1]);const payload=decoded.slice(v2?5:4);let reply;
    switch(payload[0]) {
      case 0x22:{requests++;const item=payload[1]<<8|payload[2];const value=item===0x8010?Array.from(new TextEncoder().encode("12AB34CD")):item===0x8011?[86,57,50]:item===0x8060?[11]:[0,0x80,0,0,0,1,2,3,4];reply=[0x62,payload[1],payload[2],...value];break;}
      case 0x35:{let bytes;if(payload[3]===0xdd){expect(code).toBe(2);bytes=memory;}else if(payload[3]===0xe0){bytes=new Uint8Array(1536);bytes.set([0xa5,0xc4]);bytes.set(fingerprint,4);}else {expect(payload[1]).toBe(0x10);bytes=compressed(raw);}
        blocks=[];for(let i=0;i<bytes.length;i+=blockSize)blocks.push(bytes.slice(i,i+blockSize));reply=[0x75,0x10,blockSize];break;}
      case 0x36:expect(payload.length).toBe(v2?3:2);reply=[0x76,payload[1],...blocks.shift()];break;
      case 0x37:reply=[0x77,0];break;
      case 0x2e:expect(payload).toEqual([0x2e,0x90,0x20,0]);closed=true;return;
      default:throw new Error(`unexpected command ${payload[0]}`);
    }
    const packet=v2?[1,255,0,reply.length>>>8,reply.length&255,...reply]:[1,255,reply.length+1,0,...reply];port.push(slip(packet));
  };
  return {port,raw,check:()=>{expect(closed).toBe(true);if(code===2)expect(requests).toBe(0);}};
}
for(const modelCode of [2,3,14])test(`Shearwater serial choice ${modelCode} downloads and closes with the selected wire format`,async()=> {
  const fake=simulated(modelCode),result=await downloadSerialDevice(fake.port,{family:"shearwater",modelCode},null,null);
  expect(result.serial).toBe("12AB34CD");expect(result.dives).toHaveLength(1);fake.check();expect(fake.port.events.at(-1)).toEqual(["close"]);
  const record=result.dives[0];expect(record.parseError).toBeUndefined();expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(record.dive);
  expect(JSON.parse(exportDeviceDiveJson([record.data],result)).dives).toHaveLength(1);
  if(modelCode!==2)expect(record.data).toEqual(fake.raw);
});
