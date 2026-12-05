import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup,crc3740} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const le32=(n)=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
const withCrc=(bytes)=>{const crc=crc3740(bytes);return [...bytes,crc&255,crc>>>8];};
function originalRecord() {
  const raw=[0xff,10,...le32(900),0xfe];
  for(let i=0;i<17;i++){raw.push(13);if(i%6===0)raw.push(68);}
  return raw;
}
function proRecord(){return [0,0,0,0,10,0,...le32(900),0x42,0x84,255,255];}
function ultraRecord(){return [0,0,0,0,...le32(900),10,0,0x57,4,15,0,1,0,0x77,0x74,0xdd,7,255,255,255,255];}
for(const modelCode of [1,2,3])test(`Sensus serial format ${modelCode} preserves handshake clock in backups`,async()=> {
  const raw=modelCode===1?originalRecord():modelCode===2?proRecord():ultraRecord();
  const memory=new Uint8Array(modelCode===1?32768:56320).fill(255);
  memory.set(raw,100);
  const port=new Port();let phase=0;
  if(modelCode===3) {
    const open=port.open.bind(port);
    port.open=async(options)=>{await open(options);const handshake=[1,3,0x34,0x12,...le32(1000),...new Array(16).fill(0)];setTimeout(()=>port.push([...withCrc(handshake),0xa5]),10);};
  }
  port.exchange=(request)=> {
    expect(request).toHaveLength(1);
    const command=request[0];
    if(modelCode!==3 && phase===0) {
      expect(command).toBe(0);phase=1;
      port.push(modelCode===1?[...new TextEncoder().encode("OK11"),0x10,10,0x34,0x12,...le32(1000)]:withCrc([2,1,0x9a,10,0x34,0x12,...le32(1000)]));
    } else if(modelCode===1) {
      expect(command).toBe(0x40);const sum=memory.reduce((a,b)=>a+b,0)&65535;
      port.push([...new TextEncoder().encode("DATA"),...memory,sum&255,sum>>>8,...new TextEncoder().encode("END")]);
    } else if(modelCode===2) {
      expect(command).toBe(0xb4);port.push(withCrc(memory));
    } else {
      if(phase===0) {expect(command).toBe(0x21);port.push([0xa5]);phase=1;}
      else if(phase===1) {expect(command).toBe(0xb4);const page=new Uint8Array(512).fill(255);page.set(raw);port.push([0,0,...withCrc(page),0xa5]);phase=2;}
      else {expect(command).toBe(0xa5);port.push([1,0,...withCrc(new Uint8Array(512).fill(255))]);phase=3;}
    }
  };
  const result=await downloadSerialDevice(port,{family:"reefnet-sensus",modelCode},null,null);
  expect(result.serial).toBe("4660");expect(result.dives).toHaveLength(1);
  expect(result.parserContext).toMatchObject({family:"reefnet-sensus",deviceSeconds:1000});
  expect(result.dives[0].parseError).toBeUndefined();
  const start=new Date(result.dives[0].dive.start+"Z").getTime();
  expect(Math.abs(start-(result.parserContext.hostUnixMillis-100000))).toBeLessThan(1000);
  expect(result.dives[0].dive.utc_offset).toBe(0);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([result.dives[0].data],result)).dives).toHaveLength(1);
  expect(port.events.at(-1)).toEqual(["close"]);
});
