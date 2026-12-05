// Synthetic Mares memory service traffic through the actual Wasm dispatcher.
import {afterAll,beforeAll,expect,test} from "bun:test";
import init,{downloadDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup} from "./support/serial.js";
import {Characteristic} from "./support/gatt.js";
import {memoryRecord} from "./support/mares.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const original=Object.getOwnPropertyDescriptor(globalThis,"BluetoothRemoteGATTCharacteristic");
beforeAll(()=>Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",{configurable:true,value:Characteristic}));
afterAll(()=>{if(original)Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",original);else delete globalThis.BluetoothRemoteGATTCharacteristic;});
function simulated({name="Puck Pro",size=0x40000,failFlash=false}={}){
  const write=new Characteristic(),notify=new Characteristic();write.properties={write:true};const commands=[],raw=memoryRecord(),image=new Uint8Array(size).fill(255);image.set(raw,0xa000);new DataView(image.buffer).setUint32(0x2001,0xa000+raw.length,true);
  let pending=null,next=0,reconnects=0;
  const gatt={connected:true,disconnect(){this.connected=false;},async connect(){reconnects++;this.connected=true;return this;},async getPrimaryService(uuid){expect(uuid).toBe("544e326b-5b72-c6b0-1c46-41c1bc448118");return {async getCharacteristic(uuid){if(uuid==="99a91ebd-b21f-1689-bb43-681f1f55e966")return write;expect(uuid).toBe("1d1aae28-d2a8-91a1-1242-9d2973fbe571");return notify;}};}};
  function respond(bytes){for(let i=0;i<bytes.length;i+=19)notify.push(bytes.slice(i,i+19));}
  write.exchange=bytes=>{
    if(pending===null){expect(bytes.length).toBe(2);const command=bytes[0];expect(bytes[1]).toBe(command^0xa5);commands.push(command);
      if(command===0xc2){const version=new Uint8Array(140);version.set(new TextEncoder().encode(name),0x46);respond([0xaa,...version,0xea]);}
      else if(command===0xb3){if(failFlash)throw new Error("flash query unavailable");const data=new Uint8Array(4);new DataView(data.buffer).setUint32(0,size,true);respond([0xaa,...data,0xea]);}
      else {expect(command).toBe(0xe7);pending=command;}
    }else{expect(bytes.length).toBe(8);const v=new DataView(bytes.buffer,bytes.byteOffset,bytes.byteLength),at=v.getUint32(0,true),length=v.getUint32(4,true);expect(at).toBe(next);expect(length).toBe(128);respond([0xaa,...image.slice(at,at+length),0xea]);next+=length;pending=null;}
  };
  return {device:{name:"Mares bluelink pro",gatt},commands,notify,raw,get bytesRead(){return next;},get reconnects(){return reconnects;}};
}
for(const options of [{},{name:"Quad",size:0x100000},{name:"Quad",failFlash:true}])test(`Mares shared service selects binary memory ${JSON.stringify(options)}`,async()=>{
  const fake=simulated(options),result=await downloadDevice(fake.device,"mares-genius",null,null);
  expect(result.family).toBe("mares-iconhd");expect(result.model).toBe(options.name??"Puck Pro");expect(result.modelCode).toBe(options.name==="Quad"?0x29:0x18);
  expect(result.parserContext).toEqual({family:"mares-iconhd",model:options.size===0x100000?"quad-large":options.name==="Quad"?"quad":"puck"});
  expect(result.dives).toHaveLength(1);const record=result.dives[0];expect(record.metadata.family).toBe("mares-iconhd");expect(record.data).toEqual(fake.raw);expect(record.parseError).toBeUndefined();expect(record.dive.samples[0].depth).toBe(25);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(record.dive);expect(JSON.parse(exportDeviceDiveJson([record.data],result)).dives).toHaveLength(1);
  expect(fake.bytesRead).toBe(options.size??0x40000);expect(fake.reconnects).toBe(options.failFlash?1:0);expect(fake.notify.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);
},10000);
test("Mares memory fingerprints survive shared-service dispatch",async()=>{const fake=simulated(),known=fake.raw.slice(4+40*8+6,4+40*8+16),result=await downloadDevice(fake.device,"mares-genius",known,null);expect(result.family).toBe("mares-iconhd");expect(result.dives).toHaveLength(0);});
test("Mares rejects unknown and cable-only product identities before memory reads",async()=>{for(const name of ["Unknown","Icon HD"]){const fake=simulated({name});await expect(downloadDevice(fake.device,"mares-genius",null,null)).rejects.toThrow();expect(fake.bytesRead).toBe(0);expect(fake.device.gatt.connected).toBe(false);}});
