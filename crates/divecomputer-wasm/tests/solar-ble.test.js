import {afterAll,beforeAll,expect,test} from "bun:test";
import init,{downloadSolarDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup} from "./support/serial.js";
import {Characteristic} from "./support/gatt.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const original=Object.getOwnPropertyDescriptor(globalThis,"BluetoothRemoteGATTCharacteristic");
beforeAll(()=>Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",{configurable:true,value:Characteristic}));
afterAll(()=>{if(original)Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",original);else delete globalThis.BluetoothRemoteGATTCharacteristic;});
function encode(bytes){const line=Array.from(new TextEncoder().encode(`?${bytes.length.toString(16).padStart(4,"0")}`));for(let i=0;i<bytes.length;i+=3){const a=bytes[i],b=bytes[i+1]??0,c=bytes[i+2]??0;line.push(...[a>>2,(a&3)<<4|b>>4,(b&15)<<2|c>>6,c&63].map(v=>v+32));}return [...line,13];}
function record(day){const raw=new Uint8Array(36);raw.set([24,11,day,10,30]);raw[6]=30;raw[15]=10;raw[18]=21;raw.set([4,100,144,0,0x50,0,144,0,4,200,144,0],24);return raw;}
function simulated({model="iq1204",markers="skip",fingerprint=false,badDate=false,failSubscription=false,failAfterFirst=false}={}){
  const command=new Characteristic(),notify=new Characteristic(),control=new Characteristic(),events=[],requests=[];
  command.properties={write:true};control.properties={writeWithoutResponse:true};
  control.startNotifications=async()=>{if(failSubscription)throw new Error("control subscription failed");return control;};
  control.exchange=bytes=>{events.push(["control",...bytes]);};
  const offset=model==="z1"?8:0;
  const raws=[record(23),record(24)].map(raw=>{const out=new Uint8Array(offset+raw.length);out.set(raw,offset);return out;});
  const index=new Uint8Array(1+2*(model==="z1"?8:5));index[0]=2;index.set([24,11,23,10,30],1);index.set([24,11,24,10,30],1+(model==="z1"?8:5));
  function respond(bytes){const line=encode(bytes);for(let i=0;i<line.length;i+=9)(i%18===0?notify:control).push(line.slice(i,i+9));}
  command.exchange=bytes=>{requests.push(Array.from(bytes));if(bytes[0]===0x69){respond(index);return;}
    const number=Number.parseInt(String.fromCharCode(bytes[1],bytes[2]),16);expect(number).toBe(requests.length===2?2:1);
    expect(Array.from(bytes)).toEqual([0x6c,0x30,number===2?0x32:0x31,13,0,0,0]);
    if(failAfterFirst&&number===1)throw new Error("radio unplugged");
    const raw=raws[number-1].slice();if(badDate)raw[offset+2]=22;respond(raw);
  };
  const gatt={connected:true,disconnect(){this.connected=false;},async getPrimaryService(uuid){expect(uuid).toBe("c4acde54-23a2-4008-99ae-8c4297647a12");return {async getCharacteristic(uuid){if(uuid.endsWith("7a13"))return notify;if(uuid.endsWith("7a14"))return command;expect(uuid.endsWith("7a15")).toBe(true);return control;}};}};
  return {device:{name:model==="z1"?"Z1-unresolved-suffix":"IQ1204-unresolved-suffix",gatt},metadata:{family:"tusa-dc-solar-link",parserContext:{family:"tusa-dc-solar-link",model,markers,indexOffset:1}},raws,events,requests,notify,control};
}
for(const model of ["iq1204","z1"])for(const markers of ["skip","retain"])test(`Solar Link ${model} ${markers} saves explicit choices and both notification channels`,async()=>{
  const fake=simulated({model,markers}),result=await downloadSolarDevice(fake.device,fake.metadata,null,null);
  expect(fake.events).toEqual([["control",1],["control",2]]);expect(result.serial).toBeNull();expect(result.dives).toHaveLength(2);
  expect(result.dives.map(raw=>Array.from(raw.fingerprint))).toEqual([[24,11,24,10,30],[24,11,23,10,30]]);
  expect(result.dives[0].data).toEqual(fake.raws[1]);expect(result.dives[0].parseError).toBeUndefined();expect(result.dives[0].dive.samples).toHaveLength(markers==="skip"?2:3);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);expect(JSON.parse(exportDeviceDiveJson(result.dives.map(r=>r.data),result)).dives).toHaveLength(2);
  expect(result.parserContext).toEqual(fake.metadata.parserContext);expect(fake.notify.listeners).toBe(0);expect(fake.control.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);
});
test("Solar Link uses date fingerprints and rejects missing interpretation before subscribing",async()=>{
  const fake=simulated(),result=await downloadSolarDevice(fake.device,fake.metadata,new Uint8Array([24,11,24,10,30]),null);expect(result.dives).toHaveLength(0);expect(fake.requests).toHaveLength(1);
  const fresh=simulated();await expect(downloadSolarDevice(fresh.device,{family:"tusa-dc-solar-link"},null,null)).rejects.toThrow("explicit");expect(fresh.events).toHaveLength(0);
});
test("Solar Link date and subscription failures clean both channels and end started sessions",async()=>{
  for(const options of [{badDate:true},{failSubscription:true}]){const fake=simulated(options);await expect(downloadSolarDevice(fake.device,fake.metadata,null,null)).rejects.toThrow();expect(fake.notify.listeners).toBe(0);expect(fake.control.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);if(options.badDate)expect(fake.events.at(-1)).toEqual(["control",2]);}
});
test("Solar Link retains delivered records after later failure and ends after callback failure",async()=>{
  for(const failAfterFirst of [true,false]){const fake=simulated({failAfterFirst}),received=[];await expect(downloadSolarDevice(fake.device,fake.metadata,null,raw=>{received.push(raw);if(!failAfterFirst)throw new Error("consumer failed");})).rejects.toThrow(failAfterFirst?"radio unplugged":"consumer failed");expect(received).toHaveLength(1);expect(received[0].metadata.parserContext).toEqual(fake.metadata.parserContext);expect(fake.events.at(-1)).toEqual(["control",2]);expect(fake.device.gatt.connected).toBe(false);}
});
