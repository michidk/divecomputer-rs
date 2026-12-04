// Specification-derived Genius/Horizon cable object uploads, not device captures.
import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const le32=n=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
for(const [product,code] of [["Genius",0x1c],["Horizon",0x2c]])test(`Mares ${product} cable cross-checks model and restores its log layout`,async()=> {
  const version=new Uint8Array(140);version.set(new TextEncoder().encode(product),0x46);
  const serial=new Uint8Array(16);serial.set(new TextEncoder().encode("001234"),10);
  const extra=product==="Horizon"?8:0,header=new Uint8Array(184+extra);header.set([1,0]);header.set(le32(0x7e777bce),8);header[16]=extra?1:0;header.set([1,0],32+extra);header.set([250,0],34+extra);header.set(le32(0x15|(0x4f<<7)|(1<<21)),84+extra);
  const objects=[[0x2000,2,le32(code),true],[0x2000,4,Array.from(serial),false],[0x2008,1,[1,0],true],[0x3000,2,Array.from(header),false],[0x3000,3,null,false]];
  let args=false,remaining=[],toggle=0;const port=new Port();port.exchange=request=> {
    if(args) {
      args=false;const [index,sub,value,expedited]=objects.shift();expect(Array.from(request)).toEqual([0x40,index&255,index>>>8,sub,...new Array(12).fill(0)]);
      let reply=[value===null?0x80:expedited?0x42:0x41,index&255,index>>>8,sub];reply.push(...(value===null?le32(0x08000020):expedited?value:le32(value.length)));reply.push(...new Array(16-reply.length).fill(0));
      if(value&&!expedited){remaining=value;toggle=0;}port.push([...reply,0xea]);return;
    }
    expect(request.length).toBe(2);expect(request[1]).toBe(request[0]^0xa5);
    if(request[0]===0xc2){port.push([0xaa,...version,0xea]);return;}
    if(request[0]===0xbf){args=true;port.push([0xaa]);return;}
    expect(request[0]).toBe(toggle?0xfe:0xac);const payload=remaining.slice(0,504);remaining=remaining.slice(payload.length);const flag=(toggle<<4)|(remaining.length===0?1:0);toggle^=1;port.push([0xaa,flag,...payload,0xea]);
  };
  const result=await downloadSerialDevice(port,{family:"mares-genius"},null,null);
  expect(objects).toHaveLength(0);expect(result).toMatchObject({modelCode:code,serial:"001234"});expect(result.dives).toHaveLength(1);expect(result.dives[0].parseError).toBeUndefined();
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);expect(JSON.parse(exportDeviceDiveJson([header],result)).dives).toHaveLength(1);
  expect(port.events[0][1]).toMatchObject({baudRate:115200,parity:"even"});expect(port.events.at(-1)).toEqual(["close"]);
});
test("Mares object cable rejects a BLE-only product and closes the port",async()=> {
  const version=new Uint8Array(140);version.set(new TextEncoder().encode("Sirius"),0x46);const port=new Port();port.exchange=request=>{expect(Array.from(request)).toEqual([0xc2,0x67]);port.push([0xaa,...version,0xea]);};
  await expect(downloadSerialDevice(port,{family:"mares-genius"},null,null)).rejects.toThrow("no documented object cable route");expect(port.events.at(-1)).toEqual(["close"]);
});
