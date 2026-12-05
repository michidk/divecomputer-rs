import {afterAll,beforeAll,expect,test} from "bun:test";
import init,{downloadDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup,crc3740} from "./support/serial.js";
import {Characteristic} from "./support/gatt.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const original=Object.getOwnPropertyDescriptor(globalThis,"BluetoothRemoteGATTCharacteristic");
beforeAll(()=>Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",{configurable:true,value:Characteristic}));
afterAll(()=>{if(original)Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",original);else delete globalThis.BluetoothRemoteGATTCharacteristic;});
function frame(command,data=[]){const header=new Uint8Array(7+data.length);header.set([0x7e,0]);new DataView(header.buffer).setUint32(2,data.length,true);header[6]=command;header.set(data,7);const crc=crc3740(header.slice(1),0);return [...header,crc>>8,crc&255,0,0];}
function record(time){const raw=new Uint8Array(98),v=new DataView(raw.buffer);raw[1]=21;raw[3]=32;raw[0x13]=130;v.setUint16(0x1e,1000,true);raw[0x23]=1;raw[0x2c]=2;v.setUint32(0x2d,time,true);v.setUint32(0x39,time+10,true);v.setUint16(0x43,2000,true);v.setUint16(0x45,1500,true);v.setUint16(0x5c,1,true);raw.set([0x2c,1,18,0x84],94);return raw;}
function simulated({badCrc=false,failAfterFirst=false}={}){
  const write=new Characteristic(),notify=new Characteristic(),commands=[],raws=[record(100),record(200)];write.properties={write:true};
  function respond(bytes){for(let i=0;i<bytes.length;i+=31)notify.push(bytes.slice(i,i+31));}
  write.exchange=bytes=>{
    const request=Array.from(bytes),command=bytes[6];commands.push(command);expect(request).toEqual(frame(command,request.slice(7,-4)));
    if(command===0xad)respond(frame(command,[4,0,0,0]));
    else if(command===0x91)respond(frame(command,[0,0xff,0x81,7]));
    else if(command===0xa0){const config=new Uint8Array(151);config[0x19]=2;respond(frame(command,config));}
    else if(command===0xa3){const index=bytes[7];if(failAfterFirst&&index===0)throw new Error("radio unplugged");const raw=raws[index];expect(raw).toBeDefined();const header=frame(command,raw.slice(0,94));if(badCrc)header[10]^=1;respond([...header,...frame(command,raw.slice(94,96)),...frame(command,raw.slice(96))]);}
    else expect(command).toBe(0xaa);
  };
  const gatt={connected:true,disconnect(){this.connected=false;},async getPrimaryService(uuid){expect(uuid).toBe("49535343-fe7d-4ae5-8fa9-9fafd205e455");return {async getCharacteristic(uuid){if(uuid==="49535343-8841-43f4-a8d4-ecbe34729bb3")return write;expect(uuid).toBe("49535343-1e4d-4bd9-ba61-23c647249616");return notify;}};}};
  return {device:{name:"McLean Extreme",gatt},commands,notify,raws};
}
test("McLean BLE assembles fragmented and coalesced frames and exports raw backups",async()=>{
  const fake=simulated(),result=await downloadDevice(fake.device,"mclean-extreme",null,null);
  expect(result.family).toBe("mclean-extreme");expect(result.firmware).toBe("4");expect(result.serial).toBeNull();expect(result.dives).toHaveLength(2);expect(result.dives[0].data).toEqual(fake.raws[1]);
  expect(result.dives[0].parseError).toBeUndefined();expect(result.dives[0].dive.samples[0].depth).toBe(30);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);expect(JSON.parse(exportDeviceDiveJson(result.dives.map(raw=>raw.data),result)).dives).toHaveLength(2);
  expect(fake.commands.at(-1)).toBe(0xaa);expect(fake.notify.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);
},10000);
test("McLean fingerprints stop before requesting the older log",async()=>{
  const fake=simulated(),result=await downloadDevice(fake.device,"mclean-extreme",fake.raws[1].slice(0x2d,0x31),null);expect(result.dives).toHaveLength(0);expect(fake.commands.filter(c=>c===0xa3)).toHaveLength(1);expect(fake.commands.at(-1)).toBe(0xaa);
},10000);
test("McLean closes after CRC or consumer failure and keeps earlier delivered records",async()=>{
  for(const options of [{badCrc:true},{failAfterFirst:true},{}]){const fake=simulated(options),received=[];await expect(downloadDevice(fake.device,"mclean-extreme",null,raw=>{received.push(raw);if(!options.badCrc&&!options.failAfterFirst)throw new Error("consumer failed");})).rejects.toThrow();expect(received).toHaveLength(options.badCrc?0:1);expect(fake.commands.at(-1)).toBe(0xaa);expect(fake.notify.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);}
},15000);
