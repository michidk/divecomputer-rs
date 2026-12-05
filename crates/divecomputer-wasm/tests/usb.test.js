// Synthetic USB operations exercising the actual Wasm backend and Cobalt session.
import {expect,test} from "bun:test";
import init,{downloadUsbDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const metadata=(short="any-short",log="dives",densityKgM3=1025)=>({family:"atomics-cobalt",parserContext:{family:"atomics-cobalt",densityKgM3,short,log}});
function checked(bytes){const sum=bytes.reduce((n,b)=>(n+b)&65535,0);return [...bytes,sum&255,sum>>>8];}
function record(){const bytes=new Uint8Array(262),v=new DataView(bytes.buffer);bytes.set(new TextEncoder().encode("12345678"),4);v.setUint16(20,2024,true);bytes.set([4,5,12,30,5],22);bytes[36]=2;v.setUint16(38,1000,true);bytes[42]=1;v.setUint16(80,1,true);v.setUint16(86,2000,true);bytes[228]=7;bytes[232]=32;v.setUint16(240,1,true);v.setUint16(246,2000,true);v.setUint16(248,3000,true);bytes[250]=7;bytes[251]=12;bytes[254]=68;return bytes;}
class Device {
  vendorId=0x0471;productId=0x0888;opened=false;events=[];pending=[];raw=record();
  async open(){this.events.push("open");this.opened=true;}
  async selectConfiguration(value){this.events.push(["config",value]);if(this.failConfig)throw new Error("configuration failed");this.configuration={configurationValue:value};}
  async claimInterface(value){this.events.push(["claim",value]);if(this.failClaim)throw new Error("claim failed");}
  async releaseInterface(value){this.events.push(["release",value]);if(this.failRelease)throw new Error("release failed");}
  async close(){this.events.push("close");this.opened=false;}
  async controlTransferOut(setup,data){
    this.events.push(["control",setup.request]);expect(setup).toMatchObject({requestType:"vendor",recipient:"device",value:0,index:0});expect(data.byteLength).toBe(0);
    const command=setup.request;let response;
    if(command===1)response=checked([...new TextEncoder().encode("12345678"),4,0,1,0,2,0]);
    else if(command===9||command===2)response=checked(Array.from(this.raw));
    else {expect([3,10]).toContain(command);response=[255,255];}
    this.pending=this.split64&&command!==1&&response.length>64?[response.slice(0,64),response.slice(64)]:[response];
    return {status:this.controlStatus??"ok",bytesWritten:0};
  }
  async transferIn(endpoint,length){
    expect(endpoint).toBe(2);expect(length).toBe(8192);this.events.push("read");
    if(this.hang)return new Promise(()=>{});
    if(this.rejectRead)throw new Error("device unplugged");
    const bytes=Uint8Array.from([9,9,...this.pending.shift(),8]);
    if(this.corrupt)bytes[2]^=1;
    return {status:this.readStatus??"ok",data:new DataView(bytes.buffer,2,bytes.length-3)};
  }
}
for(const [short,log] of [["any-short","dives"],["continue64","dives"],["any-short","simulator"]])test(`Cobalt USB downloads ${log} with ${short} and restores density`,async()=>{
  const device=new Device();device.split64=short==="continue64";
  const result=await downloadUsbDevice(device,metadata(short,log),null,null);expect(result).toMatchObject({family:"atomics-cobalt",modelCode:2,serial:"12345678",firmware:"4 / 1"});
  expect(result.dives).toHaveLength(1);const record=result.dives[0];expect(record.data).toEqual(device.raw);expect(record.parseError).toBeUndefined();expect(record.dive.samples).toHaveLength(1);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(record.dive);expect(JSON.parse(exportDeviceDiveJson([record.data],result)).dives).toHaveLength(1);
  expect(device.events.slice(-2)).toEqual([["release",0],"close"]);expect(device.opened).toBe(false);expect(device.events).toContainEqual(["control",log==="simulator"?2:9]);
  const fresh=parseDeviceDive(record.data,{...result,parserContext:{...result.parserContext,densityKgM3:1000}});expect(fresh.samples[0].depth).toBeGreaterThan(record.dive.samples[0].depth);
});
test("Cobalt fingerprint avoids requesting an older record",async()=>{const device=new Device(),result=await downloadUsbDevice(device,metadata(),device.raw.slice(20,26),null);expect(result.dives).toHaveLength(0);expect(device.events).not.toContainEqual(["control",10]);});
test("Cobalt rejects USB identity, parser policy and invalid density before opening",async()=>{
  for(const kind of ["identity","density","context","fingerprint"]){const device=new Device(),m=metadata();let fingerprint=null;if(kind==="identity")device.vendorId=1;if(kind==="density")m.parserContext.densityKgM3=0;if(kind==="context")delete m.parserContext;if(kind==="fingerprint")fingerprint=new Uint8Array(4);await expect(downloadUsbDevice(device,m,fingerprint,null)).rejects.toThrow();expect(device.events).toEqual([]);}
});
test("Cobalt USB setup, transfer and release failures still close the device",async()=>{
  for(const property of ["failConfig","failClaim","failRelease","rejectRead","corrupt","readStatus","controlStatus"]){const device=new Device();device[property]=property.endsWith("Status")?"stall":true;await expect(downloadUsbDevice(device,metadata(),null,null)).rejects.toThrow();expect(device.opened).toBe(false);expect(device.events.at(-1)).toBe("close");}
});
test("Cobalt timed-out USB input closes the pending transfer",async()=>{const device=new Device();device.hang=true;await expect(downloadUsbDevice(device,metadata(),null,null)).rejects.toThrow();expect(device.opened).toBe(false);expect(device.events.at(-1)).toBe("close");});
test("Cobalt preserves received raw bytes when the host callback throws",async()=>{const device=new Device();let received;await expect(downloadUsbDevice(device,metadata(),null,value=>{received=value;throw new Error("callback failed");})).rejects.toThrow("callback failed");expect(received.data).toEqual(device.raw);expect(device.opened).toBe(false);});
