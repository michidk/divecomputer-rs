// Real Wasm over specification-derived GATT traffic, not a device capture.
import {afterAll,beforeAll,expect,test} from "bun:test";
import init,{downloadDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup,crc3740} from "./support/serial.js";
import {seacRecord} from "./support/seac.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
class Characteristic extends EventTarget {
  properties={}; listeners=0;
  addEventListener(...args){this.listeners++;super.addEventListener(...args);}
  removeEventListener(...args){this.listeners--;super.removeEventListener(...args);}
  async startNotifications(){if(this.failSubscribe)throw new Error("subscription rejected");return this;}
  async writeValueWithResponse(bytes){expect(this.properties.write).toBe(true);this.exchange(bytes);}
  async writeValueWithoutResponse(bytes){expect(this.properties.writeWithoutResponse).toBe(true);expect(this.properties.write).not.toBe(true);this.exchange(bytes);}
  push(bytes){this.value=new DataView(Uint8Array.from(bytes).buffer);this.dispatchEvent(new Event("characteristicvaluechanged"));}
}
const original=Object.getOwnPropertyDescriptor(globalThis,"BluetoothRemoteGATTCharacteristic");
beforeAll(()=>Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",{configurable:true,value:Characteristic}));
afterAll(()=>{if(original)Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",original);else delete globalThis.BluetoothRemoteGATTCharacteristic;});
const be32=n=>[n>>>24&255,n>>>16&255,n>>>8&255,n&255],le32=n=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
function simulated({withoutResponse=false,shared=false,model=16}={}) {
  const notify=new Characteristic(),write=shared?notify:new Characteristic();
  write.properties={write:!withoutResponse,writeWithoutResponse:withoutResponse};
  notify.properties={...notify.properties,indicate:true};
  const characteristics=shared?[write]:[write,notify],commands=[],raw=seacRecord(),begin=0xa0000,end=0x400000,start=end-64;
  const device={name:"Seac Tablet",gatt:{connected:true,disconnect(){this.connected=false;},async getPrimaryService(uuid){expect(uuid).toBe("84968ffe-d26d-478a-b953-5010bcf58bca");return {async getCharacteristics(){return characteristics;}};}}};
  write.exchange=request=>{
    if(request.length===1){expect(request[0]).toBe(0x61);return;}
    expect(crc3740(request)).toBe(0);
    const command=request[3]<<8|request[4];commands.push(command);let payload;
    if(command===0x1833){payload=new Uint8Array(256);payload.set(le32(model),4);payload.set(le32(123456),16);}
    else if(command===0x1834){payload=new Uint8Array(256);payload.set(le32(42),20);}
    else if(command===0x1850)payload=[...be32(1),...be32(1)];
    else if(command===0x1851)payload=be32(start);
    else {
      expect(command).toBe(0x1852);const v=new DataView(request.buffer,request.byteOffset,request.byteLength),at=v.getUint32(5,false),size=v.getUint32(9,false);
      expect(at).toBeGreaterThanOrEqual(begin);expect(at+size).toBeLessThanOrEqual(end);
      payload=new Uint8Array(size).fill(255);
      for(let i=0;i<size;i++){const offset=at+i>=start?at+i-start:end-start+at+i-begin;if(offset<raw.length)payload[i]=raw[offset];}
    }
    const response=[0x55,(payload.length+7)>>>8,(payload.length+7)&255,command>>>8,command&255,...payload,9],crc=crc3740(response);response.push(crc>>>8,crc&255);
    // Split headers and bodies across notifications, with buffered tails.
    for(let i=0;i<response.length;i+=17)notify.push(response.slice(i,i+17));
  };
  return {device,write,notify,characteristics,commands,raw};
}
for(const options of [{},{withoutResponse:true},{shared:true}])test(`Seac discovers GATT roles and restores wrapping profiles ${JSON.stringify(options)}`,async()=>{
  const fake=simulated(options),result=await downloadDevice(fake.device,"seac-screen",null,null);
  expect(result).toMatchObject({modelCode:16,serial:"123456",firmware:"42"});expect(result.dives).toHaveLength(1);
  expect(result.dives[0].data).toEqual(fake.raw);expect(result.dives[0].parseError).toBeUndefined();
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([result.dives[0].data],result)).dives).toHaveLength(1);
  expect(fake.device.gatt.connected).toBe(false);expect(fake.notify.listeners).toBe(0);
});
test("Seac fingerprint skips all profile requests",async()=>{
  const fake=simulated(),result=await downloadDevice(fake.device,"seac-screen",Uint8Array.of(1,0,0,0),null);
  expect(result.dives).toHaveLength(0);expect(fake.commands).toEqual([0x1833,0x1834,0x1850]);
});
test("GATT discovery rejects missing or ambiguous roles before any command",async()=>{
  for(const kind of ["write missing","notify missing","write ambiguous","notify ambiguous"]){
    const fake=simulated();
    if(kind==="write missing")fake.write.properties={};
    if(kind==="notify missing")fake.notify.properties={};
    if(kind.includes("ambiguous")){const extra=new Characteristic();extra.properties=kind.startsWith("write")?{write:true}:{notify:true};fake.characteristics.push(extra);}
    await expect(downloadDevice(fake.device,"seac-screen",null,null)).rejects.toThrow(kind.includes("ambiguous")?"ambiguous":"no ");
    expect(fake.commands).toHaveLength(0);expect(fake.device.gatt.connected).toBe(false);expect(fake.notify.listeners).toBe(0);
  }
});
test("GATT subscription failure detaches its listener and disconnects",async()=>{
  const fake=simulated();fake.notify.failSubscribe=true;
  await expect(downloadDevice(fake.device,"seac-screen",null,null)).rejects.toThrow("subscription rejected");
  expect(fake.notify.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);
});
test("Seac checks BLE identity and propagates callback errors with cleanup",async()=>{
  const bad=simulated({model:1});await expect(downloadDevice(bad.device,"seac-screen",null,null)).rejects.toThrow("Tablet model");expect(bad.device.gatt.connected).toBe(false);
  const fake=simulated();let saved;
  await expect(downloadDevice(fake.device,"seac-screen",null,record=>{saved=record;throw new Error("callback failed");})).rejects.toThrow("callback failed");
  expect(saved.data).toEqual(fake.raw);expect(fake.device.gatt.connected).toBe(false);expect(fake.notify.listeners).toBe(0);
});
