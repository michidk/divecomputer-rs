// Specification-derived serial echo, ACK and packet-checksum simulations.
import {expect,test} from "bun:test";
import init,{downloadSerialDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {Port,backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const le32=n=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
const xor=bytes=>bytes.reduce((a,b)=>a^b,0);
for(const serialHandshake of ["required","skip"])for(const includeAck of [false,true])test(`Uwatec cradle ${serialHandshake} startup, checksum ACK ${includeAck}`,async()=> {
  const raw=new Uint8Array(84);raw.set([0xa5,0xa5,0x5a,0x5a]);raw.set(le32(raw.length),4);raw.set(le32(100),8);
  const script=serialHandshake==="required"?[[[0x1b],[1]],[[0x1c,0x10,0x27,0,0],[1]]]:[];
  script.push([[0x10],[0x50]],[[0x14],le32(12345)],[[0x1a],le32(200)],[[0xc6,...le32(0),0x10,0x27,0,0],le32(raw.length)],[[0xc4,...le32(0),0x10,0x27,0,0],[...le32(raw.length+4),...raw]]);
  const port=new Port();port.exchange=request=> {
    const [expected,payload]=script.shift();expect(Array.from(request.slice(0,7))).toEqual([255,255,255,0xa6,0x59,0xbd,0xc2]);
    expect(new DataView(request.buffer).getUint32(7,true)).toBe(expected.length);expect(Array.from(request.slice(11,-1))).toEqual(expected);expect(xor(request.slice(7))).toBe(0);
    const response=[...le32(payload.length+1),expected[0],...payload];port.push([...request,0x11,...response,xor(response)^(includeAck?0x11:0)]);
  };
  const result=await downloadSerialDevice(port,{family:"uwatec-smart",parserContext:{family:"uwatec-smart",deviceTicks:0,hostUnixMillis:0,serialHandshake}},null,null);
  expect(script).toHaveLength(0);expect(result).toMatchObject({modelCode:0x50,serial:"12345"});expect(result.parserContext).toMatchObject({serialHandshake,deviceTicks:200});
  expect(result.dives).toHaveLength(1);expect(result.dives[0].parseError).toBeUndefined();
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([raw],result)).dives).toHaveLength(1);
  expect(port.events[0][1].baudRate).toBe(57600);expect(port.events.at(-1)).toEqual(["close"]);
});
test("Uwatec cradle rejects an implicit handshake and malformed fingerprints before port open",async()=> {
  const port=new Port();await expect(downloadSerialDevice(port,{family:"uwatec-smart"},null,null)).rejects.toThrow("serialHandshake");
  await expect(downloadSerialDevice(port,{family:"uwatec-smart",parserContext:{family:"uwatec-smart",deviceTicks:0,hostUnixMillis:0,serialHandshake:"skip"}},new Uint8Array(2),null)).rejects.toThrow("fingerprint");
  expect(port.events).toEqual([]);
});
