// Specification-derived paced serial, BREAK and baud-switch simulation.
import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive,exportDeviceDiveJson,serialProfiles} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const le32=n=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
const parserContext={family:"cochran-commander",epoch:"unknown",writeHead:"big-endian16",emcCycle:"raw"};
function record() {
  const raw=new Uint8Array(260),view=new DataView(raw.buffer);raw.set([30,0,5,12,24,4]);raw.set(le32(0x20000),6);raw.set(le32(0x20000),30);view.setUint16(56,40,true);raw[45]=68;raw.set(le32(0x20004),128);view.setUint16(210,21*256,true);view.setUint16(212,32*256,true);raw.set([4,0,0,120],256);return raw;
}
test("Cochran Commander II cable paces commands, switches baud and retains context in backups",async()=> {
  const raw=record(),image=new Uint8Array(0x100000).fill(255);image.set(raw.slice(0,256));image.set(raw.slice(256),0x20000);
  const config=new Uint8Array(1024);config.set([0,1],0x46);config.set([0,4,0,2],0x6c);
  const id=new Uint8Array(67);id.set([40,67,41]);id.set([0x11,50,50],61);
  const script=[[[5,0x9d,255,0,67,0],id],[[0x96,0],config.slice(0,512)],[[0x96,1],config.slice(512)],[[0x15,0,0,0,0,0,16,4],image]];
  const port=new Port();let command=[],breaks=0;
  const signals=port.setSignals.bind(port);port.setSignals=async(value)=>{await signals(value);if(value.break===false){breaks++;setTimeout(()=>port.push([0xaa]),10);}};
  port.exchange=request=> {
    expect(request.length).toBe(1);command.push(request[0]);const [expected,reply]=script[0];expect(command).toEqual(expected.slice(0,command.length));
    if(command.length===expected.length){script.shift();command=[];if(reply===image)setTimeout(()=>{for(let at=0;at<image.length;at+=32768)port.controller.enqueue(image.slice(at,at+32768));},100);else port.push(reply);}
  };
  const result=await downloadSerialDevice(port,{family:"cochran-commander",modelCode:2,parserContext},null,null);
  expect(script).toHaveLength(0);expect(breaks).toBe(4);expect(result.dives).toHaveLength(1);expect(result.dives[0].parseError).toBeUndefined();expect(result.dives[0].data).toEqual(raw);
  expect(result.parserContext).toEqual(parserContext);expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([raw],result)).dives).toHaveLength(1);
  const opens=port.events.filter(e=>e[0]==="open");expect(opens.map(e=>e[1].baudRate)).toEqual([9600,115200]);expect(opens.every(e=>e[1].stopBits===2)).toBe(true);expect(port.events.at(-1)).toEqual(["close"]);
},10000);
test("Cochran choices preserve the disputed date and TM head interpretations",async()=> {
  const choices=serialProfiles().filter(c=>c.metadata.family==="cochran-commander");expect(choices).toHaveLength(13);
  expect(new Set(choices.filter(c=>c.metadata.modelCode===0).map(c=>c.metadata.parserContext.writeHead)).size).toBe(2);
  expect(new Set(choices.filter(c=>c.metadata.modelCode===1).map(c=>c.metadata.parserContext.epoch)).size).toBe(3);
  const port=new Port();await expect(downloadSerialDevice(port,{family:"cochran-commander",modelCode:2},null,null)).rejects.toThrow("explicit");
  await expect(downloadSerialDevice(port,{family:"cochran-commander",modelCode:6,parserContext},null,null)).rejects.toThrow("modelCode");expect(port.events).toEqual([]);
});
