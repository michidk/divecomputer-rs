// Synthetic Cressi characteristic identity and bulk notifications over real Wasm.
import {afterAll,beforeAll,expect,test} from "bun:test";
import init,{downloadDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup} from "./support/serial.js";
import {Characteristic} from "./support/gatt.js";
import {goaRecord} from "./support/cressi.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const original=Object.getOwnPropertyDescriptor(globalThis,"BluetoothRemoteGATTCharacteristic");
beforeAll(()=>Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",{configurable:true,value:Characteristic}));
afterAll(()=>{if(original)Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",original);else delete globalThis.BluetoothRemoteGATTCharacteristic;});
function simulated({badIdentity=false,badTrailer=false}={}){
  const write=new Characteristic(),notify=new Characteristic();write.properties={write:true};notify.properties={notify:true};
  const raw=goaRecord(),entry=new Uint8Array(15);entry[0]=7;entry.set(raw.slice(4,10),3);
  const reads=[],commands=[],identity=[0x12,0x34,0x56,0x78,2,200,0,0,0];
  const device={name:"2_123456",gatt:{connected:true,disconnect(){this.connected=false;},async getPrimaryService(uuid){expect(uuid).toBe("6e400001-b5a3-f393-e0a9-e50e24dc10b8");return {async getCharacteristics(){return [write,notify];},async getCharacteristic(uuid){
    const part=Number(uuid.slice(7,8));expect([3,4,5]).toContain(part);reads.push(part);return {async readValue(){const bytes=Uint8Array.from(part===3?identity.slice(0,badIdentity?4:5):part===4?identity.slice(5,7):identity.slice(7,9));const padded=Uint8Array.from([9,...bytes,8]);return new DataView(padded.buffer,1,bytes.length);}};
  }};}}};
  write.exchange=bytes=>{
    const command=Array.from(bytes);commands.push(command);expect(command).toEqual(commands.length===1?[2,0]:[3,0,7]);const payload=command[0]===2?entry:raw;
    const padded=new Uint8Array(512+16);new DataView(padded.buffer).setUint16(0,payload.length,true);padded.set(payload,2);padded.set(new TextEncoder().encode("EOT xmodem"),512);if(badTrailer)padded[512]=1;
    // Trailer and payload can straddle notifications; the announced size controls framing.
    for(let i=0;i<padded.length;i+=19)notify.push(padded.slice(i,i+19));
  };
  return {device,notify,reads,commands,raw,identity};
}
test("Cressi reads all identity parts and downloads a reproducible raw record",async()=>{
  const fake=simulated(),result=await downloadDevice(fake.device,"cressi-goa",null,null);
  expect(fake.reads).toEqual([3,4,5]);expect(result).toMatchObject({modelCode:2,serial:String(0x78563412),firmware:"200"});expect(result.parserContext.identity).toEqual([...fake.identity,4,0]);
  expect(result.dives).toHaveLength(1);const record=result.dives[0];expect(record.data.slice(15)).toEqual(fake.raw);expect(record.parseError).toBeUndefined();expect(record.dive.samples[0].depth).toBe(12.3);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(record.dive);expect(JSON.parse(exportDeviceDiveJson([record.data],result)).dives).toHaveLength(1);expect(fake.device.gatt.connected).toBe(false);expect(fake.notify.listeners).toBe(0);
},10000);
test("Cressi fingerprint prevents any dive payload request",async()=>{const fake=simulated(),result=await downloadDevice(fake.device,"cressi-goa",fake.raw.slice(4,10),null);expect(result.dives).toHaveLength(0);expect(fake.commands).toEqual([[2,0]]);},10000);
test("Cressi rejects wrong identity lengths and malformed bulk trailers with cleanup",async()=>{for(const options of [{badIdentity:true},{badTrailer:true}]){const fake=simulated(options);await expect(downloadDevice(fake.device,"cressi-goa",null,null)).rejects.toThrow(options.badIdentity?"characteristic length":"bulk trailer");expect(fake.device.gatt.connected).toBe(false);expect(fake.notify.listeners).toBe(0);}},10000);
test("Cressi emits raw records before propagating callback exceptions",async()=>{const fake=simulated();let saved;await expect(downloadDevice(fake.device,"cressi-goa",null,value=>{saved=value;throw new Error("callback failed");})).rejects.toThrow("callback failed");expect(saved.data.slice(15)).toEqual(fake.raw);expect(fake.device.gatt.connected).toBe(false);},10000);
