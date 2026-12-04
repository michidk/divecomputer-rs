// Specification-derived complete i330R/DSX GATT packets, not captured traffic.
import {afterAll,beforeAll,expect,test} from "bun:test";
import init,{downloadI330rDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup,crc3740} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const le32=n=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
function crc8(bytes){let crc=0;for(const byte of bytes){crc^=byte;for(let i=0;i<8;i++)crc=((crc<<1)^((crc&128)?0x12:0))&255;}return crc;}
function packet(flags,command,payload){const bytes=[0xcd,flags,command,0,payload.length,...payload];bytes[3]=crc8(bytes);return bytes;}
class Characteristic extends EventTarget {
  async startNotifications(){return this;}
  async writeValueWithResponse(bytes){this.write(Uint8Array.from(bytes));}
  push(bytes){this.value=new DataView(Uint8Array.from(bytes).buffer);this.dispatchEvent(new Event("characteristicvaluechanged"));}
}
const original=Object.getOwnPropertyDescriptor(globalThis,"BluetoothRemoteGATTCharacteristic");
beforeAll(()=>Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",{configurable:true,value:Characteristic}));
afterAll(()=>{if(original)Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",original);else delete globalThis.BluetoothRemoteGATTCharacteristic;});
function record(dsx){
  const entry=dsx?512:64,header=dsx?768:144,sample=dsx?32:16,footer=dsx?64:48,data=new Uint8Array(header+sample+footer),v=new DataView(data.buffer);
  data.set([14,30,12,6,24],3);data[entry+0x24]=10;v.setUint16(header+2,1000,true);v.setUint16(header+4,20,true);v.setUint16(header+10,680,true);
  if(dsx){data[45]=1;data[entry+0x70]=30;data[entry+0x71]=85;data[header]=0x10;v.setUint16(header+12,130,true);v.setUint16(header+14,2000,true);data[header+16]=17;data[header+19]=4;}else data[header+9]=130;
  v.setUint16(header+sample+8,10,true);v.setUint16(header+sample+10,1000,true);return data;
}
function simulated(code=0x4744){
  const dsx=code===0x4741,entry=dsx?512:64,begin=dsx?0x800000:0x102000,end=dsx?0x880000:0x106000,profile=dsx?0x1000000:0x10a000,flashEnd=dsx?0x2000000:0x400000,raw=record(dsx),v=new DataView(raw.buffer);
  v.setUint32(8,profile,true);v.setUint32(12,profile+raw.length-entry,true);
  const notify=new Characteristic(),write=new Characteristic(),commands=[];
  const device={name:dsx?"GA123456":"GD123456",gatt:{connected:true,disconnect(){this.connected=false;},async getPrimaryService(uuid){expect(uuid).toBe("ca7b0001-f785-4c38-b599-c7c5fbadb034");return {async getCharacteristic(uuid){if(uuid==="ca7b0003-f785-4c38-b599-c7c5fbadb034")return write;expect(uuid).toBe("ca7b0002-f785-4c38-b599-c7c5fbadb034");return notify;}};}}};
  function respond(command,payload,status){for(let at=0;at<payload.length;at+=96)notify.push(packet(0,command,payload.slice(at,at+96)));notify.push(packet(0xc0,command,[status,0]));}
  function checked(bytes){const crc=crc3740(bytes.slice(0,254));bytes[254]=crc>>>8;bytes[255]=crc&255;return Array.from(bytes);}
  write.write=bytes=>{
    const request=Array.from(bytes),saved=request[3];request[3]=0;expect(saved).toBe(crc8(request));const flags=bytes[1],command=bytes[2],payload=bytes.slice(5);commands.push([flags,command,Array.from(payload)]);let response=[],status=2;
    if(command===0xfa){if(flags===0x40)status=1;else {expect(bytes.length).toBe(21);status=payload.every(b=>b===7)?2:13;}}
    else if(command===0xfb){if(flags===0x40)status=1;else{expect(Array.from(payload)).toEqual([0,1,2,3,4,5]);response=new Array(16).fill(7);}}
    else if(command===0x21){response=new Array(16).fill(0);response[12]=code>>>8;response[13]=code&255;}
    else if(command===0x97){expect(Array.from(payload.slice(0,4))).toEqual(dsx?[255,255,255,255]:[55,48,49,85]);status=1;}
    else if(command===0x27){const bytes=new Uint8Array(256);bytes.set([0x56,0x34,0x12],12);response=checked(bytes);}
    else if(command===0x2f){const bytes=new Uint8Array(256),view=new DataView(bytes.buffer);for(const [offset,value] of [[0x50,begin],[0x54,end-1],[0x58,begin],[0x5c,begin+entry-(dsx?0:1)],[0x70,profile],[0x74,flashEnd-1],[0x78,profile],[0x7c,profile+raw.length-entry]])view.setUint32(offset,value,true);response=checked(bytes);}
    else {expect(command).toBe(0x0d);const view=new DataView(payload.buffer,payload.byteOffset,payload.byteLength),address=view.getUint32(0,true),size=view.getUint32(4,true);if(address===begin){expect(size).toBe(entry);response=Array.from(raw.slice(0,entry));}else{expect(address).toBe(profile);expect(size).toBe(raw.length-entry);response=Array.from(raw.slice(entry));}}
    respond(command,response,status);
  };
  return {device,commands,raw};
}
for(const code of [0x4744,0x474d,0x4741])test(`i330R/DSX ${code.toString(16)} pairs, downloads, and restores raw records`,async()=>{
  const fake=simulated(code);let stored,requested=0;
  const result=await downloadI330rDevice(fake.device,null,async()=>{requested++;expect(fake.commands.at(-1).slice(0,2)).toEqual([0x80,0xfa]);return "012345";},value=>{stored=value;},null,null);
  expect(requested).toBe(1);expect(stored).toEqual(new Uint8Array(16).fill(7));expect(result).toMatchObject({modelCode:code,serial:"123456",family:"pelagic-i330r"});expect(result.dives).toHaveLength(1);expect(result.dives[0].parseError).toBeUndefined();expect(result.dives[0].dive.samples[0].depth).toBeGreaterThan(0);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);expect(JSON.parse(exportDeviceDiveJson([result.dives[0].data],result)).dives).toHaveLength(1);expect(fake.device.gatt.connected).toBe(false);expect(result.accessCode).toBeUndefined();
});
test("i330R stored access code avoids PIN prompts and fingerprint skips profile reads",async()=>{
  const first=simulated(),saved=await downloadI330rDevice(first.device,new Uint8Array(16).fill(7),()=>{throw new Error("must not prompt");},null,null,null);
  const next=simulated(),result=await downloadI330rDevice(next.device,new Uint8Array(16).fill(7),null,null,saved.dives[0].fingerprint,null);expect(result.dives).toHaveLength(0);expect(next.commands.filter(c=>c[1]===0x0d)).toHaveLength(1);expect(next.commands.some(c=>c[1]===0xfb)).toBe(false);
});
test("i330R PIN cancellation and invalid digits stop before submitting PIN and disconnect",async()=>{
  for(const value of [null,"12a456","12345"]){const fake=simulated();await expect(downloadI330rDevice(fake.device,null,()=>Promise.resolve(value),null,null,null)).rejects.toThrow(value===null?"cancelled":"six digits");expect(fake.commands.some(c=>c[1]===0xfb)).toBe(false);expect(fake.device.gatt.connected).toBe(false);}
});
