// Real Wasm over synthetic specification-derived traffic; no hardware capture.
import {afterAll,beforeAll,expect,test} from "bun:test";
import init,{downloadDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup} from "./support/serial.js";
import {Characteristic} from "./support/gatt.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const original=Object.getOwnPropertyDescriptor(globalThis,"BluetoothRemoteGATTCharacteristic");
beforeAll(()=>Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",{configurable:true,value:Characteristic}));
afterAll(()=>{if(original)Object.defineProperty(globalThis,"BluetoothRemoteGATTCharacteristic",original);else delete globalThis.BluetoothRemoteGATTCharacteristic;});
const hex=n=>n.toString(16).padStart(2,"0").toUpperCase();
function frame(command,data=[],start="$") {const length=data.length*2,sum=-(command+length+data.reduce((a,b)=>a+b,0))&255;return new TextEncoder().encode(start+[command,sum,length,...data].map(hex).join("")+"\n");}
function record(day){const raw=new Uint8Array(40),v=new DataView(raw.buffer);raw[2]=2;raw[3]=21;v.setUint16(4,1013,true);v.setUint16(6,2025,true);raw.set([day,7,30,12],8);v.setUint16(12,1,true);v.setUint16(22,2013,true);raw[26]=10;v.setUint16(36,230,true);v.setUint16(38,2013,true);return raw;}
function simulated({withoutResponse=false,shared=false}={}){
 const notify=new Characteristic(),write=shared?notify:new Characteristic();write.properties={write:!withoutResponse,writeWithoutResponse:withoutResponse};notify.properties={...notify.properties,notify:true};
 const characteristics=shared?[write]:[write,notify],commands=[],raws=[record(2),record(1)];
 function respond(lines){const bytes=lines.flatMap(line=>Array.from(line));for(let i=0;i<bytes.length;i+=17)notify.push(bytes.slice(i,i+17));}
 write.exchange=request=>{expect(request.length).toBeLessThanOrEqual(20);const text=new TextDecoder().decode(request),command=parseInt(text.slice(1,3),16),number=parseInt(text.slice(7,9),16);commands.push([command,number]);expect(request).toEqual(frame(command,[number],"#"));
 if(command===0x58)respond([frame(command,[0x96])]);
 else if(command===0x5a)respond([frame(command,[1,2,3,4,5,6])]);
 else if(command===0x40)respond([frame(command,[2])]);
 else if(command===0x41){const h=raws[number-1].slice(0,36);respond([frame(command,[36]),frame(0x42,h.slice(0,18)),frame(0x42,h.slice(18))]);}
 else {expect(command).toBe(0x43);respond([frame(command,[0,4]),frame(0x44,raws[number-1].slice(36))]);}};
 const device={name:"COSMIQ",gatt:{connected:true,disconnect(){this.connected=false;},async getPrimaryService(uuid){expect(uuid).toBe("6e400001-b5a3-f393-e0a9-e50e24dcca9e");return {async getCharacteristics(){return characteristics;}};}}};
 return {device,write,notify,characteristics,commands,raws};
}
for(const options of [{},{withoutResponse:true},{shared:true}])test(`COSMIQ discovers roles and restores fragmented ASCII downloads ${JSON.stringify(options)}`,async()=>{
 const fake=simulated(options),result=await downloadDevice(fake.device,"deepblu-cosmiq",null,null);
 expect(result).toMatchObject({serial:"67305985",firmware:"22"});expect(result.dives).toHaveLength(2);expect(result.dives[0].data).toEqual(fake.raws[0]);expect(result.dives[0].parseError).toBeUndefined();expect(result.dives[0].dive.samples).toHaveLength(1);
 expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);expect(JSON.parse(exportDeviceDiveJson(result.dives.map(raw=>raw.data),result)).dives).toHaveLength(2);
 expect(fake.notify.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);
});
test("COSMIQ fingerprint avoids older profile requests",async()=>{const fake=simulated(),result=await downloadDevice(fake.device,"deepblu-cosmiq",fake.raws[1].slice(6,12),null);expect(result.dives).toHaveLength(1);expect(fake.commands.filter(([command])=>command===0x43)).toEqual([[0x43,1]]);});
test("COSMIQ rejects missing or ambiguous GATT roles before commands",async()=>{for(const kind of ["write missing","notify missing","write ambiguous","notify ambiguous"]){const fake=simulated();if(kind==="write missing")fake.write.properties={};if(kind==="notify missing")fake.notify.properties={};if(kind.includes("ambiguous")){const extra=new Characteristic();extra.properties=kind.startsWith("write")?{write:true}:{notify:true};fake.characteristics.push(extra);}await expect(downloadDevice(fake.device,"deepblu-cosmiq",null,null)).rejects.toThrow(kind.includes("ambiguous")?"ambiguous":"no ");expect(fake.commands).toHaveLength(0);expect(fake.device.gatt.connected).toBe(false);expect(fake.notify.listeners).toBe(0);}});
test("COSMIQ subscription failure cleans up",async()=>{const fake=simulated();fake.notify.failSubscribe=true;await expect(downloadDevice(fake.device,"deepblu-cosmiq",null,null)).rejects.toThrow("subscription rejected");expect(fake.notify.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);});
test("COSMIQ callback errors preserve the delivered raw backup and stop profiles",async()=>{const fake=simulated();let saved;await expect(downloadDevice(fake.device,"deepblu-cosmiq",null,raw=>{saved=raw;throw new Error("consumer failed");})).rejects.toThrow("consumer failed");expect(saved.data).toEqual(fake.raws[0]);expect(readSavedDives(backup({...saved.metadata,dives:[saved]}),parseDeviceDive).dives[0].dive.samples).toHaveLength(1);expect(fake.commands.filter(([command])=>command===0x43)).toEqual([[0x43,1]]);expect(fake.notify.listeners).toBe(0);expect(fake.device.gatt.connected).toBe(false);});
