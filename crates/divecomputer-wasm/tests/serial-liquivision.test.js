// Specification-derived Liquivision frames and memory, not a hardware capture.
import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive,exportDeviceDiveJson,serialProfiles} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup,crc3740} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const key=0x67488404;
const context={family:"liquivision-lynx",extended:"eighteen",xenCrc:"exclude-two",pacing:"burst"};
function crc32(bytes) {
  let value=0xffffffff;
  for(const byte of bytes){value^=byte<<24;for(let i=0;i<8;i++)value=(value<<1)^((value&0x80000000)?0x04c11db7:0);}
  return (value^0xffffffff)>>>0;
}
function memory() {
  const image=new Uint8Array(0x200000).fill(255),h=new Uint8Array(96),v=new DataView(h.buffer),m=new DataView(image.buffer);
  v.setUint32(4,30,true);v.setUint32(8,1,true);v.setUint32(12,2,true);v.setUint32(16,0x19000,true);v.setUint16(26,1000,true);v.setUint16(28,2500,true);v.setUint16(52,4,true);v.setUint16(56,3,true);v.setUint16(58,2024,true);
  v.setUint32(0,crc32([4,0x84,0x48,0x67,...h.slice(4,94)]),true);
  image.set([0,0,1,0],0x46);m.setUint32(0x4a,0x19000,true);m.setUint32(0x4e,0x19018,true);image.set(h,0x1000);
  image.set([7,128,0,0,0,0,32,0,15,128,0,0,0,0,1,0,0x20,0x4e,0,0,0xc4,9,180,0],0x19000);
  return image;
}
function fakeDevice({failFinish=false,badModel=false}={}) {
  const image=memory(),port=new Port();let wake=0,reads=0,finished=0,pending=[];
  port.exchange=request=> {
    if(request.every(b=>b===0xaa)){wake+=request.length;return;}
    pending.push(...request);if(pending.length<16)return;
    expect(pending.length).toBe(16);const frame=Uint8Array.from(pending);pending=[];
    expect(Array.from(frame.slice(0,2))).toEqual([0,0xb1]);expect(Array.from(frame.slice(14))).toEqual([0x0b,0x0e]);
    const text=new TextDecoder().decode(frame.slice(2,14));let payload;
    if(text==="FINISHFINISH"){finished++;if(failFinish)throw new Error("FINISH failed");return;}
    if(text==="INFOINFOINFO")payload=Uint8Array.from([badModel?9:2,0,4,0x84,0x48,0x67]);
    else if(text==="MOREINFOMORE")payload=Uint8Array.from([42,0,0,0,2,0,0,0,0,0,0,0]);
    else {expect(text.slice(0,4)).toBe("PAGE");expect(text.slice(4,7)).toBe(text.slice(7,10));expect(text[10]).toBe(text[11]);const address=Number(text.slice(4,7))*4096+Number(text[10])*1024;payload=image.slice(address,address+1024);reads++;}
    const crc=crc3740(payload);port.push([0xc5,...payload,crc>>>8,crc&255]);
  };
  return {port,counts:()=>({wake,reads,finished})};
}
test("Liquivision auto-identifies, downloads and restores the original keyed records",async()=> {
  const fake=fakeDevice(),result=await downloadSerialDevice(fake.port,{family:context.family,parserContext:context},null,null);
  expect(fake.counts()).toEqual({wake:6000,reads:2048,finished:1});expect(result.modelCode).toBe(2);expect(result.serial).toBe("42");expect(result.firmware).toBe("67488404");expect(result.parserContext).toEqual({...context,key});
  expect(result.dives).toHaveLength(1);const record=result.dives[0];expect(record.parseError).toBeUndefined();expect(record.dive.samples).toHaveLength(1);expect(record.dive.gas_mixes[0].oxygen).toBe(32);expect(record.dive.samples[0].pressures[0].pressure).toBe(200);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(record.dive);expect(JSON.parse(exportDeviceDiveJson([record.data],result)).dives).toHaveLength(1);
  expect(fake.port.events[0][1].baudRate).toBe(9600);expect(fake.port.events).toContainEqual(["signals",{dataTerminalReady:false}]);expect(fake.port.events).toContainEqual(["signals",{requestToSend:false}]);expect(fake.port.events.at(-1)).toEqual(["close"]);
  expect(()=>parseDeviceDive(record.data,{...result,parserContext:context})).toThrow("firmware key");
  expect(()=>parseDeviceDive(record.data,{...result,modelCode:9})).toThrow("INFO model");
  expect(()=>parseDeviceDive(record.data,{...result,parserContext:{...context,key:0}})).toThrow("firmware key");
});
test("Liquivision preserves callback data and closes the port after FINISH fails",async()=> {
  const fake=fakeDevice({failFinish:true}),received=[];
  await expect(downloadSerialDevice(fake.port,{family:context.family,parserContext:context},null,r=>received.push(r))).rejects.toThrow("FINISH failed");
  expect(received).toHaveLength(1);expect(received[0].parseError).toBeUndefined();expect(fake.port.events.at(-1)).toEqual(["close"]);
});
test("Liquivision rejects unknown hardware identity before reading memory",async()=> {
  const fake=fakeDevice({badModel:true});
  await expect(downloadSerialDevice(fake.port,{family:context.family,parserContext:context},null,null)).rejects.toThrow("INFO model");
  expect(fake.counts().reads).toBe(0);expect(fake.port.events.at(-1)).toEqual(["close"]);
});
test("Liquivision picker keeps all conflicting format and pacing choices explicit",()=> {
  const choices=serialProfiles().filter(c=>c.metadata.family===context.family);expect(choices).toHaveLength(8);
  expect(new Set(choices.map(c=>JSON.stringify(c.metadata.parserContext))).size).toBe(8);
  for(const choice of choices){expect(choice.metadata.modelCode).toBeNull();expect(choice.metadata.parserContext.key).toBeNull();}
});

test("Liquivision depth-only stop serializes without an invented duration or ceiling",()=> {
  const image=memory(),header=image.slice(0x1000,0x1060),v=new DataView(header.buffer);
  v.setUint32(12,1,true);
  v.setUint32(0,crc32([4,0x84,0x48,0x67,...header.slice(4,94)]),true);
  const data=Uint8Array.from([...header,5,128,0,0,0,0,0x58,2,0xc4,9,180,0]);
  const metadata={family:context.family,modelCode:2,serial:"42",parserContext:{...context,key}};
  const dive=parseDeviceDive(data,metadata);
  expect(dive.samples[0].deco).toEqual({kind:"stop",depth:6});
  expect(dive.samples[0].ceiling == null).toBe(true);
  const restored=readSavedDives(backup({...metadata,dives:[{data,fingerprint:data.slice(0,4)}]}),parseDeviceDive);
  expect(restored.dives[0].dive.samples[0].deco).toEqual({kind:"stop",depth:6});
});
