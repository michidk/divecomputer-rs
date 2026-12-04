// Specification-derived bit-reversed Aladin/Memomouse transfers, not captures.
import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const le32=n=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
const xor=bytes=>bytes.reduce((a,b)=>a^b,0);
const reverse=b=>{let n=0;for(let i=0;i<8;i++){n=n<<1|b&1;b>>>=1;}return n;};
function memory() {
  const image=new Uint8Array(2044),v=new DataView(image.buffer);v.setUint16(0x7f2,1,false);image[0x7f4]=1;image[0x7bc]=0xf4;image.set([1,2,3],0x7ed);v.setUint32(0x7f8,101,false);image[0x601]=0x12;v.setUint16(0x602,64<<6,false);v.setUint32(0x607,100,false);image[0x60b]=0xf8;image[0]=255;image[24]=6;v.setUint16(25,(64<<6)|4,false);image[0x7f6]=26;return image;
}
function directWire() {
  const bytes=[0xaa,0xaa,0xaa,0,...memory()],sum=bytes.reduce((a,b)=>a+b,0)&65535;return [...bytes,sum&255,sum>>>8].map(reverse);
}
function rawRecord() {
  const image=memory();return Uint8Array.from([1,2,3,0xf4,...image.slice(0x600,0x60c)].map((value,index,array)=>index>=11&&index<=14?array[25-index]:value).concat([26,0],Array.from(image.slice(1,27))));
}
function outer(body) {
  const inner=[body.length&255,body.length>>>8,...body];inner.push(xor(inner));const wire=[];
  for(let at=0;at<inner.length;at+=126){const chunk=inner.slice(at,at+126),packet=[chunk.length,...chunk];packet.push(xor(packet));wire.push(...packet.map(reverse));}return wire;
}
function simulated(route,failDtr=false) {
  const port=new Port();let commands=0;
  const signals=port.setSignals.bind(port);port.setSignals=async(value)=>{
    await signals(value);
    if(value.dataTerminalReady===true)port.push(route==="direct"?directWire():outer(Array.from(new TextEncoder().encode("mouse"))));
    if(value.dataTerminalReady===false&&failDtr)throw new Error("DTR cleanup failed");
  };
  port.exchange=request=> {
    if(request.length===1){expect(request[0]).toBe(0x60);return;}
    expect(route).toBe("memomouse");const logical=Array.from(request,reverse);expect(logical.slice(0,8)).toEqual([7,5,0,0x55,0,0,0,0]);expect(xor(logical)).toBe(0);commands++;
    const raw=rawRecord();port.push([0x60,...outer([0,...le32(101),...raw,...raw])]);
  };
  return {port,commands:()=>commands};
}
for(const route of ["direct","memomouse"])test(`Uwatec ${route} saves the transfer clock for reproducible parsing`,async()=> {
  const fake=simulated(route),result=await downloadSerialDevice(fake.port,{family:"uwatec-aladin-memomouse",parserContext:{family:"uwatec-aladin-memomouse",route}},null,null);
  expect(result.dives).toHaveLength(1);const record=result.dives[0];expect(record.parseError).toBeUndefined();expect(result.parserContext).toMatchObject({route,deviceTicks:101});
  expect(record.dive.samples).toHaveLength(1);expect(record.dive.gas_mixes[0].oxygen).toBe(32);expect(record.dive.utc_offset).toBe(0);
  expect(Math.abs(new Date(record.dive.start+"Z").getTime()-(result.parserContext.hostUnixMillis-500))).toBeLessThan(1);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(record.dive);expect(JSON.parse(exportDeviceDiveJson([record.data],result)).dives).toHaveLength(1);
  expect(fake.port.events[0][1].baudRate).toBe(route==="direct"?19200:9600);expect(fake.port.events.at(-1)).toEqual(["close"]);expect(fake.commands()).toBe(route==="direct"?0:1);
});
test("Aladin retains raw records if DTR cleanup fails before the clock is returned",async()=> {
  const fake=simulated("direct",true),received=[];
  await expect(downloadSerialDevice(fake.port,{family:"uwatec-aladin-memomouse",parserContext:{family:"uwatec-aladin-memomouse",route:"direct"}},null,r=>received.push(r))).rejects.toThrow("DTR cleanup failed");
  expect(received).toHaveLength(1);expect(received[0].parseError).toContain("device clock");expect(received[0].data.length).toBeGreaterThan(18);expect(fake.port.events.at(-1)).toEqual(["close"]);
});
