// Synthetic Divesoft GATT conversations, not captured hardware sessions.
import {afterAll,beforeAll,expect,test} from "bun:test";
import init,{downloadDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup} from "./support/serial.js";
import {Characteristic} from "./support/gatt.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const original=Object.getOwnPropertyDescriptor(globalThis,"BluetoothRemoteGATTCharacteristic");
beforeAll(()=>Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",{configurable:true,value:Characteristic}));
afterAll(()=>{if(original)Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",original);else delete globalThis.BluetoothRemoteGATTCharacteristic;});
function crc(bytes,poly,initial){let value=initial;for(const byte of bytes){value^=byte;for(let i=0;i<8;i++)value=(value>>>1)^((value&1)?poly:0);}return value;}
const text=value=>Array.from(new TextEncoder().encode(value)),le32=n=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
function record(v2,count=1){const width=v2?64:32,raw=new Uint8Array(width+count*16),v=new DataView(raw.buffer);raw.set(text(v2?"DiVE":"DivE"));v.setUint32(8,500000000,true);v.setUint32(12,v2?30:(1<<27)|30,true);if(v2){raw[18]=1;v.setUint32(20,count,true);v.setInt16(24,200,true);v.setUint16(28,1234,true);v.setInt16(40,120,true);raw.set(text("LOG000123456"),52);}else{v.setUint32(16,count|(200<<18),true);v.setUint16(20,1234,true);}v.setUint16(4,crc(raw.slice(6,width),0xa001,65535),true);for(let i=0;i<count;i++){const at=width+i*16;v.setUint32(at,(i+1)<<4,true);v.setUint16(at+4,1234,true);v.setUint32(at+8,200<<20,true);}return raw;}
function frame(sequence,index,last,kind,payload){const bytes=[index%16<<4|sequence,last?64:0,kind&255,kind>>>8,payload.length&255,payload.length>>>8,...payload],checksum=crc(bytes,0x8408,65535)^65535;bytes.push(checksum&255,checksum>>>8);return [0x7e,...bytes.flatMap(byte=>[0x7d,0x7e].includes(byte)?[0x7d,byte^32]:[byte]),0x7e];}
function decoded(wire){expect(wire[0]).toBe(0x7e);expect(wire.at(-1)).toBe(0x7e);const bytes=[];for(let i=1;i<wire.length-1;i++){if(wire[i]===0x7d)bytes.push(wire[++i]^32);else bytes.push(wire[i]);}const checksum=crc(bytes.slice(0,-2),0x8408,65535)^65535;expect(bytes.slice(-2)).toEqual([checksum&255,checksum>>>8]);return bytes;}
function simulated({v2=false,count=1,compression=0,mismatch=false,model=19}={}){
  const write=new Characteristic(),notify=new Characteristic();write.properties={write:true};notify.properties={notify:true};
  const commands=[],raw=record(v2,count),width=v2?64:32,mark=new Array(20).fill(42),version=new Uint8Array(26);version[0]=model;version.set([1,2,3],3);version.set(le32(123),6);version.set(text("ABCDE00000123456"),10);
  const device={name:"Freedom",gatt:{connected:true,disconnect(){this.connected=false;},async getPrimaryService(uuid){expect(uuid).toBe("0000fcef-0000-1000-8000-00805f9b34fb");return {async getCharacteristics(){return [write,notify];}};}}};
  write.exchange=wire=>{const bytes=decoded(Array.from(wire)),kind=bytes[2]|bytes[3]<<8,sequence=bytes[0]&15,payload=bytes.slice(6,-2);commands.push(kind);let answer,response=kind+1;
    if(kind===2){expect(payload).toEqual([1,0,...text("divecomputer-rs")]);answer=new Array(36).fill(0);answer[0]=compression;}
    else if(kind===4)answer=Array.from(version);
    else if(kind===66){expect(payload).toEqual([255,255,255,255,1,100]);answer=[...le32(7),...mark,...raw.slice(0,width)];response=v2?71:67;}
    else{expect(kind).toBe(64);expect(payload).toEqual([...le32(7),0,0,0,0,...le32(raw.length)]);answer=Array.from(raw);if(mismatch)answer[8]^=1;}
    const stream=[];for(let at=0,index=0;at<answer.length;at+=256,index++)stream.push(...frame(sequence,index,at+256>=answer.length,response,answer.slice(at,at+256)));
    for(let i=0;i<stream.length;i+=19)notify.push(stream.slice(i,i+19));
  };
  return {device,write,notify,commands,raw,version,mark};
}
for(const v2 of [false,true])for(const compression of [0,1])test(`Divesoft BLE log v${v2?2:1} negotiation ${compression} preserves version and independent log serial`,async()=>{
  const fake=simulated({v2,count:300,compression}),result=await downloadDevice(fake.device,"divesoft-freedom",null,null);
  expect(result).toMatchObject({modelCode:19,firmware:"1.2.3 build 123"});expect(result.parserContext.route).toEqual({kind:"ble",version:Array.from(fake.version)});
  expect(result.dives).toHaveLength(1);const record=result.dives[0];expect(record.data).toEqual(fake.raw);expect(record.parseError).toBeUndefined();expect(record.dive.samples).toHaveLength(300);
  expect(record.dive.device.serial).toBe(v2?"LOG000123456":"ABCDE00000123456");expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(record.dive);
  expect(JSON.parse(exportDeviceDiveJson([record.data],result)).dives).toHaveLength(1);expect(fake.device.gatt.connected).toBe(false);expect(fake.notify.listeners).toBe(0);
  expect(()=>parseDeviceDive(record.data,{...result,modelCode:10})).toThrow("model conflicts");
  const wrong=JSON.parse(backup(result));wrong.dives[0].fingerprint="00000000";expect(()=>readSavedDives(JSON.stringify(wrong),parseDeviceDive)).toThrow("20 bytes");
});
test("Divesoft BLE fingerprint stops before dive data reads",async()=>{const fake=simulated(),result=await downloadDevice(fake.device,"divesoft-freedom",Uint8Array.from(fake.mark),null);expect(result.dives).toHaveLength(0);expect(fake.commands).toEqual([2,4,66]);});
test("Divesoft rejects unknown negotiation values, unknown BLE models, and changed headers with cleanup",async()=>{
  for(const [options,error] of [[{compression:2},"compression"],[{model:2},"BLE model"],[{mismatch:true},"header or length"]]){const fake=simulated(options);await expect(downloadDevice(fake.device,"divesoft-freedom",null,null)).rejects.toThrow(error);expect(fake.device.gatt.connected).toBe(false);expect(fake.notify.listeners).toBe(0);}
});
test("Divesoft raw callback survives a host callback exception",async()=>{const fake=simulated();let saved;await expect(downloadDevice(fake.device,"divesoft-freedom",null,record=>{saved=record;throw new Error("callback failed");})).rejects.toThrow("callback failed");expect(saved.data).toEqual(fake.raw);expect(fake.device.gatt.connected).toBe(false);});
