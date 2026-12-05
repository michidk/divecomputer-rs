import {afterAll,beforeAll,expect,test} from "bun:test";
import init,{bluetoothProfiles,downloadOstcDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup} from "./support/serial.js";
import {Characteristic} from "./support/gatt.js";
import {legacy,modern,u24} from "./support/ostc.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const original=Object.getOwnPropertyDescriptor(globalThis,"BluetoothRemoteGATTCharacteristic");
beforeAll(()=>Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",{configurable:true,value:Characteristic}));
afterAll(()=>{if(original)Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",original);else delete globalThis.BluetoothRemoteGATTCharacteristic;});
const terminal="0000fefb-0000-1000-8000-00805f9b34fb",ublox="2456e1b9-26e2-8f83-e744-f34f01e9d701";
function simulated({generation="hw-os",radio="terminal",fingerprint=false,failData=false,badCredit=false,badProfile=false}={}){
  const frog=generation==="frog",record=frog?legacy(0x22):modern(generation==="ostc4-or5"),events=[],script=[];
  if(frog){
    const id=new Uint8Array(17);id.set([0xd2,4]);
    const header=record.slice(0,256);u24(header,2,100);u24(header,5,100+6+record.length-256);
    const table=new Uint8Array(65536).fill(255);table.set(header,7*256);
    script.push([[0xbb],[0x4d]],[[0x69],[0x69,...id,0x4d]],[[0x61],[...table,0x4d]]);
    if(!fingerprint)script.push([[0x66],[0x66]],[[7],[...header,...record.slice(256),0x4d]]);
  }else{
    const id=new Uint8Array(64);id.set([0x39,0x30,3,94]);
    const compact=new Uint8Array(16);compact.set(record.slice(9,12));compact.set(record.slice(12,22),3);compact.set(record.slice(80,82),13);compact[15]=record[8];
    const table=new Uint8Array(4096).fill(255);table.set(compact,7*16);
    const fixed=(command,data)=>script.push([[command],[command,...data,0x4d]]);
    fixed(0xbb,[]);fixed(0x60,generation==="ostc4-or5"?[0,0x3b,0,0,0x43]:[0,0x13,0,2,0]);fixed(0x69,id);fixed(0x6d,table);
    if(!fingerprint)script.push([[0x66],[0x66]],[[7],badProfile?[...record.slice(0,-1),0,0x4d]:[...record,0x4d]]);
  }
  script.push([[255],[255]]);
  const creditWrite=new Characteristic(),creditNotify=radio==="ublox"?creditWrite:new Characteristic();creditWrite.properties={write:true};
  const dataWrite=new Characteristic(),dataNotify=radio==="ublox"?dataWrite:new Characteristic();dataWrite.properties={writeWithoutResponse:true};
  creditNotify.startNotifications=async()=>{events.push("credit-subscribe");return creditNotify;};
  dataNotify.startNotifications=async()=>{events.push("data-subscribe");if(failData)throw new Error("data subscription failed");return dataNotify;};
  let allowance=0,hostCredits=0,pending=[];
  function flush(){while(allowance>0&&pending.length){allowance--;dataNotify.push(pending.shift());}}
  creditWrite.exchange=bytes=>{
    expect(bytes.length).toBe(1);events.push(["grant",bytes[0]]);allowance+=bytes[0];
    if(events.filter(e=>Array.isArray(e)&&e[0]==="grant").length===1)creditNotify.push(badCredit?[1,2]:[10]);
    flush();
  };
  dataWrite.exchange=bytes=>{
    expect(hostCredits++).toBeLessThan(10);events.push(["data",...bytes]);
    const next=script.shift();expect(next).toBeDefined();const [expected,reply]=next;expect(Array.from(bytes)).toEqual(expected);
    for(let i=0;i<reply.length;i+=17)pending.push(reply.slice(i,i+17));
    flush();
  };
  const service=radio==="ublox"?ublox:terminal;
  const roles=radio==="ublox"?new Map([["2456e1b9-26e2-8f83-e744-f34f01e9d703",dataWrite],["2456e1b9-26e2-8f83-e744-f34f01e9d704",creditWrite]]):new Map([
    ["00000001-0000-1000-8000-008025000000",dataWrite],["00000002-0000-1000-8000-008025000000",dataNotify],
    ["00000003-0000-1000-8000-008025000000",creditWrite],["00000004-0000-1000-8000-008025000000",creditNotify]]);
  const gatt={connected:true,disconnect(){this.connected=false;},async getPrimaryService(uuid){if(uuid!==service)throw new DOMException("service absent","NotFoundError");return {async getCharacteristic(uuid){expect(roles.has(uuid)).toBe(true);return roles.get(uuid);}};}};
  return {device:{name:"OSTC",gatt},metadata:{family:"hw-ostc3",parserContext:{family:"hw-ostc3",generation,options:{datePolicy:"total-rounded-minutes"}}},events,script,record,creditNotify,dataNotify};
}
for(const generation of ["hw-os","ostc4-or5","frog"])for(const radio of ["terminal","ublox"])test(`OSTC ${generation} ${radio} credits and raw backup`,async()=>{
  const fake=simulated({generation,radio}),result=await downloadOstcDevice(fake.device,fake.metadata,null,null);
  expect(fake.events.slice(0,3)).toEqual(["credit-subscribe","data-subscribe",["grant",254]]);
  expect(fake.script).toHaveLength(0);expect(result.serial).toBe(generation==="frog"?"1234":"12345");expect(result.dives).toHaveLength(1);
  const raw=result.dives[0];expect(raw.parseError).toBeUndefined();expect(raw.dive.samples[0].depth).toBe(1);expect(raw.metadata.parserContext.generation).toBe(generation);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(raw.dive);expect(JSON.parse(exportDeviceDiveJson([raw.data],result)).dives).toHaveLength(1);
  expect(fake.events.some(e=>Array.isArray(e)&&e[0]==="grant"&&e[1]===222)).toBe(true);
  expect(fake.creditNotify.listeners).toBe(0);expect(fake.dataNotify.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);
},10000);
test("OSTC exposes both service permissions and requires explicit generation before connecting",async()=>{
  expect(bluetoothProfiles().filter(p=>p.family==="hw-ostc3").map(p=>p.service)).toEqual([terminal,ublox]);
  const fake=simulated();await expect(downloadOstcDevice(fake.device,{family:"hw-ostc3"},null,null)).rejects.toThrow("generation");expect(fake.events).toHaveLength(0);
  await expect(downloadOstcDevice(fake.device,fake.metadata,new Uint8Array(4),null)).rejects.toThrow("five");expect(fake.events).toHaveLength(0);
});
test("OSTC fingerprints skip profile requests after the credited header table",async()=>{
  const fake=simulated({fingerprint:true}),result=await downloadOstcDevice(fake.device,fake.metadata,fake.record.slice(12,17),null);
  expect(result.dives).toHaveLength(0);expect(fake.script).toHaveLength(0);expect(fake.device.gatt.connected).toBe(false);
});
test("OSTC cleans both subscriptions after malformed credits or a failed second subscription",async()=>{
  for(const options of [{badCredit:true},{failData:true}]){const fake=simulated(options);await expect(downloadOstcDevice(fake.device,fake.metadata,null,null)).rejects.toThrow();expect(fake.creditNotify.listeners).toBe(0);expect(fake.dataNotify.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);}
});
test("OSTC callback failure still exits download mode and disconnects",async()=>{
  const fake=simulated();let received;
  await expect(downloadOstcDevice(fake.device,fake.metadata,null,raw=>{received=raw;throw new Error("consumer failed");})).rejects.toThrow("consumer failed");
  expect(received.metadata.parserContext.generation).toBe(fake.metadata.parserContext.generation);expect(received.metadata.parserContext.options.datePolicy).toBe("total-rounded-minutes");expect(received.data.length).toBeGreaterThan(256);expect(fake.script).toHaveLength(0);expect(fake.device.gatt.connected).toBe(false);
});
