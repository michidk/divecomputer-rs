// Specification-derived synthetic devices, not recorded hardware traffic.
import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive,exportDeviceDiveJson,serialProfiles} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
function memoryRecord() {
  const data=new Uint8Array(416),view=new DataView(data.buffer),h=324;
  view.setUint32(0,data.length,true);
  for(const [offset,value] of [[2,40],[4,250],[6,12],[8,30],[10,5],[12,3],[14,124],[16,1<<10]])view.setUint16(h+offset,value,true);
  for(let i=0;i<40;i++){view.setUint16(4+i*8,250,true);view.setUint16(6+i*8,180,true);}
  return data;
}
function legacyRecord() {
  const data=new Uint8Array(57),view=new DataView(data.buffer);
  view.setUint16(0,57,true);view.setUint16(2,123,true);data.set([24,4,5,12,30],49);
  view.setUint16(54,1,true);view.setUint16(47,123,true);data[46]=18;
  return data;
}
function verify(result,depth) {
  expect(result.dives).toHaveLength(1);const record=result.dives[0];
  expect(record.parseError).toBeUndefined();expect(record.dive.samples[0].depth).toBe(depth);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(record.dive);
  expect(JSON.parse(exportDeviceDiveJson([record.data],result)).dives).toHaveLength(1);
}
test("Mares binary cable retains the explicit layout and fingerprint through backup",async()=> {
  const image=new Uint8Array(0x40000).fill(255),raw=memoryRecord();image.set(raw,0xa000);new DataView(image.buffer).setUint32(0x2001,0xa000+raw.length,true);
  let next=0,awaiting=false;const port=new Port();port.exchange=(request)=> {
    if(!awaiting){expect(Array.from(request)).toEqual([0xe7,0x42]);port.push([0xaa]);awaiting=true;return;}
    expect(request.length).toBe(8);const view=new DataView(request.buffer);expect(view.getUint32(0,true)).toBe(next);expect(view.getUint32(4,true)).toBe(256);
    port.push([...image.slice(next,next+256),0xea]);next+=256;awaiting=false;
  };
  const metadata={family:"mares-iconhd",parserContext:{family:"mares-iconhd",model:"puck"}};
  const result=await downloadSerialDevice(port,metadata,null,null);verify(result,25);
  expect(result.parserContext).toEqual(metadata.parserContext);expect(result.dives[0].fingerprint.length).toBe(10);expect(next).toBe(image.length);
  expect(port.events[0][1]).toMatchObject({baudRate:115200,parity:"even"});expect(port.events.at(-1)).toEqual(["close"]);
  next=0;expect((await downloadSerialDevice(port,metadata,result.dives[0].fingerprint,null)).dives).toHaveLength(0);
});
const ascii=(bytes)=>{const digits=Array.from(bytes,b=>b.toString(16).padStart(2,"0")).join("").toUpperCase();const sum=Array.from(digits).reduce((sum,c)=>sum+c.charCodeAt(0),0)&255;return new TextEncoder().encode(`<${digits}${sum.toString(16).padStart(2,"0").toUpperCase()}>`);};
for(const variant of ["puck","nemo","darwin","darwin-air"])test(`Mares ${variant} cable retains dump model and parser context`,async()=> {
  const image=new Uint8Array(0x4000).fill(255),view=new DataView(image.buffer);let raw;
  if(variant.startsWith("darwin")) {
    const air=variant==="darwin-air",header=air?60:52,begin=air?0xcc0:0xb30;
    raw=new Uint8Array(header+(air?3:2));const v=new DataView(raw.buffer);v.setUint16(0,2024,false);raw.set([4,5,12,30],2);v.setUint16(6,1,false);v.setUint16(8,100,false);v.setUint16(header,100,true);
    image.set(raw.slice(0,header),0x100);image.set(raw.slice(header),begin);view.setUint16(0x8a,begin+raw.length-header,false);image[0x8c]=0;
  } else {raw=legacyRecord();image[1]=variant==="nemo"?0:7;image.set(raw,0x70);view.setUint16(0x6b,0x70+raw.length,true);}
  let next=0;const port=new Port();
  if(variant==="nemo") {
    const open=port.open.bind(port);port.open=async(options)=> {
      await open(options);
      // Let both documented input purges finish before the unsolicited transfer.
      setTimeout(()=> {port.push(new Array(20).fill(0xee));for(let at=0;at<image.length;at+=32){const block=image.slice(at,at+32),sum=block.reduce((s,b)=>s+b,0)&255;port.push([...block,sum,...block,sum]);}next=image.length;},150);
    };
    port.exchange=()=>{throw new Error("Nemo must not send commands");};
  } else port.exchange=(request)=> {
    const bytes=new TextDecoder().decode(request),digits=bytes.slice(1,9);expect(bytes).toBe(new TextDecoder().decode(ascii(Uint8Array.from([0x51,next&255,next>>>8,32]))));
    expect(digits.slice(0,2)).toBe("51");if(variant.startsWith("darwin"))port.push(request);
    port.push(ascii(image.slice(next,next+32)));next+=32;
  };
  const metadata={family:"mares-nemo-puck-darwin",parserContext:{family:"mares-nemo-puck-darwin",variant}};
  const result=await downloadSerialDevice(port,metadata,null,null);verify(result,variant.startsWith("darwin")?10:12.3);
  expect(result.parserContext).toEqual(metadata.parserContext);expect(result.dives[0].fingerprint.length).toBe(variant.startsWith("darwin")?6:5);expect(next).toBe(image.length);
  expect(port.events[0][1]).toMatchObject({baudRate:variant==="puck"?38400:9600});expect(port.events.at(-1)).toEqual(["close"]);
},60000);
test("Mares picker exposes distinct memory layouts and rejects absent context",async()=> {
  const choices=serialProfiles().filter(c=>["mares-iconhd","mares-nemo-puck-darwin"].includes(c.metadata.family));expect(choices).toHaveLength(14);
  for(const family of ["mares-iconhd","mares-nemo-puck-darwin"]) {
    const port=new Port();await expect(downloadSerialDevice(port,{family},null,null)).rejects.toThrow("explicit");expect(port.events).toEqual([]);
  }
  expect(()=>parseDeviceDive(legacyRecord(),{family:"mares-nemo-puck-darwin",parserContext:{family:"mares-nemo-puck-darwin",variant:"puck"}})).toThrow("modelCode");
});
