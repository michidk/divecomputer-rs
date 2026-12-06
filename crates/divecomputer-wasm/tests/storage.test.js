// Specification-derived mounted-file trees, not captured device files.
import {expect,test} from "bun:test";
import init,{downloadFileDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const le32=n=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
function crc16(bytes,initial=0){let value=initial;for(const byte of bytes){value^=byte;for(let i=0;i<8;i++)value=(value>>>1)^((value&1)?0xa001:0);}return value;}
function file(path,bytes){const result=new File([Uint8Array.from(bytes)],path.split("/").at(-1));Object.defineProperty(result,"webkitRelativePath",{value:path});return result;}
function fit(){
  const records=[0x40,0,0,12,0,1,0,1,0,0,53,0x41,0,0,20,0,3,253,4,0x86,92,4,0x86,13,1,1,1,...le32(0x40bda520),...le32(12345),18,0xa1,...le32(23456),0x7f];
  const result=[14,0x20,0x54,8,...le32(records.length),...new TextEncoder().encode(".FIT")],h=crc16(result);result.push(h&255,h>>>8,...records);const crc=crc16(result);return [...result,crc&255,crc>>>8];
}
function dlf(time){const data=new Uint8Array(48),v=new DataView(data.buffer);data.set(new TextEncoder().encode("DivE"));v.setUint32(8,time,true);v.setUint32(12,(1<<27)|0x1e,true);v.setUint32(16,1|(200<<18),true);v.setUint16(20,1234,true);v.setUint16(4,crc16(data.slice(6,32),65535),true);v.setUint32(32,10<<4,true);v.setUint16(36,1234,true);v.setUint32(40,200<<20,true);return data;}
function black(time,extra=0){const summary=new Uint8Array(25+extra),v=new DataView(summary.buffer);v.setUint32(0,time,true);v.setUint16(8,234,true);v.setUint16(16,100,true);v.setUint16(18,1185,true);summary[24]=32;return summary;}
const profile=[6,0,0xb0,7,6,0,0x11,0x4a,6,0,0xe2,0x10,11,0,0x80,0x0c];
function verify(result,count){expect(result.dives).toHaveLength(count);for(const record of result.dives)expect(record.parseError).toBeUndefined();const restored=readSavedDives(backup(result),parseDeviceDive);expect(restored.dives.map(r=>r.dive)).toEqual(result.dives.map(r=>r.dive));expect(JSON.parse(exportDeviceDiveJson(result.dives.map(r=>r.data),result)).dives).toHaveLength(count);}
test("Garmin folder imports FIT content and skips a known timestamp",async()=> {
  const files=[file("watch/Primary/GARMIN/ACTIVITY/one.FIT",fit())];
  const result=await downloadFileDevice(files,{family:"garmin-descent"},null,null);verify(result,1);expect(result.dives[0].dive.samples[0].depth).toBe(12.345);
  expect((await downloadFileDevice(files,{family:"garmin-descent"},result.dives[0].fingerprint,null)).dives).toHaveLength(0);
});
for(const tail of ["preserve","ceiling-setpoint"])test(`Divesoft folder import preserves ${tail} policy`,async()=> {
  const metadata={family:"divesoft-freedom",parserContext:{family:"divesoft-freedom",tail}},files=[file("freedom/DiVeLoG/a.dlf",dlf(100)),file("freedom/DiVeLoG/b.DLF",dlf(200))];
  const result=await downloadFileDevice(files,metadata,null,null);verify(result,2);expect(Array.from(result.dives[0].fingerprint)).toEqual(le32(200));expect(result.dives[0].dive.samples[0].depth).toBe(12.34);
  expect((await downloadFileDevice(files,metadata,Uint8Array.from(le32(100)),null)).dives).toHaveLength(1);
});
for(const timing of ["tick-seconds","legacy-five-seconds"])test(`Black folder retains separate file boundaries with ${timing}`,async()=> {
  const metadata={family:"xdeep-black",parserContext:{family:"xdeep-black",timing}},files=[file("black/LBDATA/a/SUMMARY.BIN",black(100)),file("black/LBDATA/a/LOGBOOK.BIN",profile),file("black/LBDATA/b/SUMMARY.BIN",black(200,7)),file("black/LBDATA/b/LOGBOOK.BIN",profile)];
  const result=await downloadFileDevice(files,metadata,null,null);verify(result,2);expect(result.dives[0].dive.samples[0].time).toBe(timing==="tick-seconds"?6000:5000);expect(new DataView(result.dives[0].data.buffer).getUint32(0,true)).toBe(32);
  expect(Array.from(result.dives[0].data.slice(4,36))).toEqual(Array.from(black(200,7)));expect(Array.from(result.dives[0].data.slice(36))).toEqual(profile);
  const malformed=Uint8Array.from([255,255,255,255,...result.dives[0].data.slice(4)]);expect(()=>parseDeviceDive(malformed,metadata)).toThrow("summary range");
});
test("directory selection rejects mixed roots, navigation, duplicate paths and ambiguous case",async()=> {
  for(const [paths,message] of [
    [["a/Garmin/Activity/one.fit","b/Garmin/Activity/two.fit"],"mixed roots"],
    [["a/../one.fit"],"unsafe browser file path"],
    [["a/Garmin/Activity/one.fit","a/Garmin/Activity/one.fit"],"duplicate"],
    [["a/Garmin/Activity/one.fit","a/garmin/Activity/two.fit"],"path case"],
  ])await expect(downloadFileDevice(paths.map(path=>file(path,fit())),{family:"garmin-descent"},null,null)).rejects.toThrow(message);
});
test("folder import checks file size before reading and retains records on callback failure",async()=> {
  const huge=file("watch/Garmin/Activity/huge.fit",[]);Object.defineProperty(huge,"size",{value:16*1024*1024+1});huge.arrayBuffer=()=>{throw new Error("must not read oversized file");};
  await expect(downloadFileDevice([huge],{family:"garmin-descent"},null,null)).rejects.toThrow("size limit");
  let received;
  await expect(downloadFileDevice([file("watch/Garmin/Activity/a.fit",fit())],{family:"garmin-descent"},null,raw=>{received=raw;throw new Error("callback failed");})).rejects.toThrow("onDive threw");expect(received.data.length).toBe(fit().length);
});

test("Divesoft recorded ceiling survives parsing, backup import and DiveJSON export",async()=> {
  const data=dlf(100);new DataView(data.buffer).setUint16(44,325,true);
  const metadata={family:"divesoft-freedom",parserContext:{family:"divesoft-freedom",tail:"ceiling-setpoint"}};
  const result=await downloadFileDevice([file("freedom/DiVeLoG/deco.dlf",data)],metadata,null,null);
  verify(result,1);
  expect(result.dives[0].dive.samples[0].ceiling).toBe(3.25);
  expect(result.dives[0].dive.samples[0].deco == null).toBe(true);
  const output=JSON.parse(exportDeviceDiveJson(result.dives.map(r=>r.data),result));
  expect(output.dives[0].recordings[0].profile.ceiling).toEqual({times:[10000],values:[325]});
  const preserved=await downloadFileDevice([file("freedom/DiVeLoG/deco.dlf",data)],{family:"divesoft-freedom",parserContext:{family:"divesoft-freedom",tail:"preserve"}},null,null);
  expect(preserved.dives[0].dive.samples[0].ceiling == null).toBe(true);
});
