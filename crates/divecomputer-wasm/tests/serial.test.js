import { Port, hex, backup, crc3740 } from "./support/serial.js";
import { expect, test } from "bun:test";
import init, { downloadSerialDevice, parseDeviceDive, exportDeviceDiveJson } from "../www/pkg/divecomputer_wasm.js";
import { readSavedDives } from "../www/files.js";
await init({ module_or_path: await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm", import.meta.url)).arrayBuffer() });

function frame(payload) {
  const checksum = (-payload.reduce((a, b) => a + b, 0)) & 255;
  return [2, payload.length & 255, payload.length >>> 8, ...payload, checksum, 3];
}
function zeagleRecord() {
  const bytes = new Uint8Array(35);
  for (const [offset, digits] of [[1,[1,2,3]], [5,[2,3,4]], [8,[2,6]], [10,[11]], [11,[2,9]], [22,[1,8,5]], [25,[1,2,0]], [28,[1,2]], [30,[3,0]], [46,[2,1]], [44,[3,2]], [42,[15,0]]]) {
    digits.forEach((value,i) => { const n=offset+i; bytes[n>>1] = (n%2) ? (bytes[n>>1]&240)|value : (bytes[n>>1]&15)|(value<<4); });
  }
  bytes.set([0x21,0x23,0xff],32);
  return bytes;
}


test("Web Serial downloads Zeagle, retains partial chunks and releases both stream locks", async () => {
  const raw = zeagleRecord();
  const memory = new Uint8Array(32768).fill(255);
  memory.set(raw,0x3fa0);
  memory.set([0xa0,0x3f],0x7ec0);
  memory.set([0,0,0xc3,0x3f],0x7f3c);
  const port = new Port();
  let requests = 0;
  port.exchange = (request) => {
    requests++;
    const payload = Array.from(request.slice(3,-2));
    expect(Array.from(request)).toEqual(frame(payload));
    port.push(request); // cable echoes each command
    if (payload[0] === 0x41) port.push(frame(new Array(8).fill(0)));
    else {
      expect(payload[0]).toBe(0x4d);
      const address = payload[1] | (payload[2] << 8);
      port.push(frame([0,...memory.slice(address,address+64)]));
    }
  };
  const received = [];
  const result = await downloadSerialDevice(port, { family:"zeagle-n2ition3", serial:"test-serial" }, null, (dive) => received.push(dive));
  expect(requests).toBe(513);
  expect(port.events[0]).toEqual(["open", { baudRate:4800, dataBits:8, parity:"none", stopBits:1, flowControl:"none", bufferSize:4096 }]);
  expect(port.events.slice(-3)).toEqual([["cancel"],["writer-close"],["close"]]);
  expect(received).toHaveLength(1);
  expect(received[0].parseError).toBeUndefined();
  expect(received[0].dive.start).toBe("2026-11-29T12:30:00");
  const saved = JSON.stringify({...result, dives:result.dives.map((r)=>({data:hex(r.data),fingerprint:hex(r.fingerprint)}))});
  expect(readSavedDives(saved,parseDeviceDive).dives[0].dive).toEqual(received[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([raw],result)).dives).toHaveLength(1);
});

test("Web Serial closes streams after a malformed device reply", async () => {
  const port = new Port();
  port.exchange = (request) => { port.push(new Array(request.length+13).fill(0)); };
  await expect(downloadSerialDevice(port,{family:"zeagle-n2ition3"},null,null)).rejects.toThrow("echo");
  expect(port.events.slice(-3)).toEqual([["cancel"],["writer-close"],["close"]]);
});

test("serial routes reject unsupported families before opening a port", async () => {
  const port = new Port();
  await expect(downloadSerialDevice(port,{family:"made-up"},null,null)).rejects.toThrow("not implemented");
  expect(port.events).toEqual([]);
});

function eonMemory() {
  const raw = new Uint8Array(17);
  raw.set([20,0x80,32,0x26,0x11,0x29,0x12,0x34,10,0x7e,0xf6,0x80,50,0],3);
  const memory = new Uint8Array(2304);
  memory[0x11d] = 0x80;
  memory.set(raw,0x120);
  memory[0x120+raw.length] = 0x82;
  return memory;
}

test("EON serial downloads retain explicit format context for backup parsing", async () => {
  const memory = eonMemory();
  const port = new Port();
  port.exchange = (request) => {
    expect(Array.from(request)).toEqual([0x50]);
    port.push([...memory,memory.reduce((a,b)=>a+b,0)&255]);
  };
  const metadata = {family:"suunto-solution-eon",parserContext:{family:"suunto-solution-eon",model:"eon"}};
  const received = [];
  const result = await downloadSerialDevice(port,metadata,null,(dive)=>received.push(dive));
  expect(result.parserContext).toEqual(metadata.parserContext);
  expect(received).toHaveLength(1);
  expect(received[0].parseError).toBeUndefined();
  expect(received[0].dive.start).toBe("2026-11-29T12:34:00");
  expect(received[0].dive.samples).toHaveLength(2);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(received[0].dive);
  expect(port.events[0][1]).toMatchObject({baudRate:1200,stopBits:2});
  expect(port.events.filter(([kind,signals])=>kind==="signals" && signals.dataTerminalReady !== undefined)).toEqual([["signals",{dataTerminalReady:false}]]);
  expect(port.events.at(-1)).toEqual(["close"]);
  const again = new Port();
  // Reuse the same image while stopping at the saved fingerprint.
  again.exchange = () => again.push([...memory,memory.reduce((a,b)=>a+b,0)&255]);
  expect((await downloadSerialDevice(again,metadata,result.dives[0].fingerprint,null)).dives).toHaveLength(0);
});

test("EON serial checksum errors still clear DTR and close the port", async () => {
  const port = new Port();
  port.exchange = () => port.push([...new Uint8Array(2304),1]);
  await expect(downloadSerialDevice(port,{family:"suunto-solution-eon",parserContext:{family:"suunto-solution-eon",model:"eon"}},null,null)).rejects.toThrow();
  expect(port.events).toContainEqual(["signals",{dataTerminalReady:false}]);
  expect(port.events.at(-1)).toEqual(["close"]);
  const unopened = new Port();
  await expect(downloadSerialDevice(unopened,{family:"suunto-solution-eon"},null,null)).rejects.toThrow("explicit");
  expect(unopened.events).toEqual([]);
});

// Independent CRC implementation for the synthetic device, not the production codec.

test("Leonardo serial dump preserves model and serial for parsing and export", async () => {
  const memory = new Uint8Array(32000).fill(255);
  const word = (at,value) => { memory[at]=value&255; memory[at+1]=value>>>8; };
  memory.set([1,0x12,0x34,0x56]);
  word(0x64,0x100); word(0x66,0x143e);
  memory.fill(0,0x100,0x152);
  word(0x102,0x1438); word(0x104,0x143c); word(0x106,1);
  memory.set([24,3,15,10,20],0x108); memory[0x119]=21;
  word(0x1438,0x143c); word(0x143a,123); word(0x143c,0x1438);
  const port = new Port();
  port.exchange = (request) => {
    expect(new TextDecoder().decode(request)).toBe("{123DBA}");
    port.push(new TextEncoder().encode("{!D5B3}"));
    port.push(memory);
    port.push(new TextEncoder().encode(crc3740(memory).toString(16).toUpperCase().padStart(4,"0")));
  };
  const result = await downloadSerialDevice(port,{family:"cressi-leonardo"},null,null);
  expect(result.modelCode).toBe(1);
  expect(result.serial).toBe(String(0x563412));
  expect(result.dives).toHaveLength(1);
  expect(result.dives[0].parseError).toBeUndefined();
  expect(result.dives[0].dive.samples[0].depth).toBe(12.3);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([result.dives[0].data],result)).dives).toHaveLength(1);
  expect(port.events.at(-1)).toEqual(["close"]);
  expect(()=>parseDeviceDive(result.dives[0].data,{family:"cressi-leonardo",modelCode:1,serial:"16777216"})).toThrow("24-bit");
  expect(()=>parseDeviceDive(result.dives[0].data,{family:"cressi-leonardo",modelCode:256,serial:"1"})).toThrow("8-bit");
  expect(()=>parseDeviceDive(result.dives[0].data,{family:"cressi-leonardo",parserContext:{family:"suunto-solution-eon",model:"eon"}})).toThrow("conflicts");
});

test("legacy parser dispatch respects Vyper/Spyder model and Edy/SP2 layouts", () => {
  for (const [modelCode,spyder] of [[1,true],[10,false]]) {
    const raw = new Uint8Array(spyder ? 17 : 22);
    raw[3]=20; raw[5]=100;
    if (!spyder) raw[6]=32;
    raw.set([26,11,29,12,34],spyder ? 6 : 9);
    raw.set(spyder ? [20,0x7e,0xec,0x80,10,50] : [20,0x7e,0xec,0x80,10,0,50,0],spyder ? 11 : 14);
    const parsed = parseDeviceDive(raw,{family:"suunto-vyper",modelCode});
    expect(parsed.start).toBe("2026-11-29T12:34:00");
    expect(parsed.samples.length).toBeGreaterThan(0);
    expect(()=>parseDeviceDive(raw,{family:"suunto-vyper",modelCode:999})).toThrow("known modelCode");
  }
  const edy = new Uint8Array(34);
  for (const [at,digits] of [[8,[2,4]],[10,[12]],[11,[1,5]],[25,[1,2,3]],[28,[1,0]],[30,[2,0]],[46,[2,1]],[44,[15]]]) {
    digits.forEach((value,i)=> { const n=at+i; edy[n>>1]=(n%2) ? (edy[n>>1]&240)|value : (edy[n>>1]&15)|(value<<4); });
  }
  edy.set([1,0x23],32);
  expect(parseDeviceDive(edy,{family:"cressi-edy",modelCode:8}).samples[0].depth).toBe(12.3);
  expect(()=>parseDeviceDive(edy,{family:"cressi-edy"})).toThrow("modelCode");
  const sp2 = new Uint8Array(36);
  sp2[0]=1; sp2.set([29,11,26,30,20,10,15,1],2);
  sp2.set([0xd2,4],20); sp2[26]=9;
  new DataView(sp2.buffer).setUint32(32,0x04d2 | (0x01c2<<14) | (0x4b<<24),true);
  expect(parseDeviceDive(sp2,{family:"sporasub-sp2"}).samples[0].depth).toBe(12.34);
});

test("Solution backups preserve empty fingerprints and explicit model selection", () => {
  const raw = new Uint8Array([0,0,0,0x7d,5,0x81,0x80,2]);
  const saved = {family:"suunto-solution-eon",parserContext:{family:"suunto-solution-eon",model:"solution"},dives:[{data:hex(raw),fingerprint:""}]};
  const restored = readSavedDives(JSON.stringify(saved),parseDeviceDive);
  expect(restored.dives[0].parseError).toBeUndefined();
  expect(restored.dives[0].dive.duration).toBe(300000);
  expect(restored.dives[0].fingerprint).toHaveLength(0);
  expect(()=>readSavedDives(JSON.stringify({...saved,parserContext:{family:saved.family,model:"eon"}}),parseDeviceDive)).toThrow("fingerprint");
});

function sumBlock(bytes, width, nibbles, trailer) {
  const out=[0x5a];
  for(let at=0;at<bytes.length;at+=width) {
    const page=bytes.slice(at,at+width);
    out.push(...page,page.reduce((sum,b)=>sum+(nibbles ? (b>>>4)+(b&15) : b),0)&255);
  }
  if(trailer!==undefined) out.push(trailer);
  return out;
}

test("Veo serial cable downloads raw records, closes and retains model identity", async () => {
  const memory=new Uint8Array(0x8000).fill(255);
  memory.fill(0,0,16); memory.set([0x42,0x4c],8); memory.set([1,23,45],11);
  memory.fill(0,0x40,0x50); memory.set([0,4,0x10,4],0x44);
  for(const [at,first,last] of [[0x400,0x60,0x62],[0x408,0x63,0x65]]) {
    memory.fill(0,at,at+8); memory.set([first,0,last,0],at+4);
  }
  memory.fill(0x11,0x600,0x630); memory.fill(0x22,0x630,0x660);
  const port=new Port(); let quit=false;
  port.exchange=(request)=> {
    switch(request[0]) {
      case 0x55: port.push(new TextEncoder().encode("PPS--OK_V2.00")); break;
      case 0x90: port.push(sumBlock(new TextEncoder().encode("VEO 250 R10 256K"),16,false,0xa5)); break;
      case 0x20: {
        const first=request[1]|request[2]<<8,last=request[3]|request[4]<<8;
        expect(last-first).toBeLessThan(4);
        port.push(sumBlock(memory.slice(first*16,(last+1)*16),16,false,0xa5)); break;
      }
      case 0x98: quit=true; break;
      default: throw new Error("unexpected Veo command");
    }
  };
  const result=await downloadSerialDevice(port,{family:"pelagic-veo250"},null,null);
  expect(result).toMatchObject({modelCode:0x424c,serial:"12345"});
  expect(result.dives).toHaveLength(2);
  expect(result.dives[0].data.slice(8)).toEqual(new Uint8Array(48).fill(0x22));
  expect(result.dives[0].parseError).toBeString();
  expect(quit).toBe(true);
  expect(port.events.at(-1)).toEqual(["close"]);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].data).toEqual(result.dives[0].data);
});

for (const ai of [false,true]) test(`VT serial ${ai ? "500 AI INTR" : "MOD"} startup and close`, async () => {
  const memory=new Uint8Array(ai ? 0x20000 : 0x8000).fill(255);
  memory.fill(0,0,16); memory.set(ai ? [0x41,0x51] : [0x42,0x45],8);
  const entry=new Uint8Array(8);
  if(ai) {
    memory.set([0x21,0x43,0x65],11); memory.fill(0,0x110,0x120); memory.set([1,1],0x112);
    entry.set([0x20,0,0x22,0],4); memory.fill(0x31,0x200,0x230);
  } else {
    memory.set([0x12,0x34,0x56],10); memory.fill(0,0x40,0x50); memory.set([0x40,2,0x40,2],0x44);
    entry.set([0x44,0x60,4],5); memory.set(entry,0x240); memory.fill(0x31,0x440,0x470);
  }
  const port=new Port(); let quit=false;
  port.exchange=(request)=> {
    switch(request[0]) {
      case 0xaa: expect(ai).toBe(false); port.push(new TextEncoder().encode("MOD--OK_V2.00")); break;
      case 0x20: expect(ai).toBe(true); port.push(new TextEncoder().encode("INTR-OK_V1.11")); break;
      case 0x88: port.push(sumBlock(new Uint8Array(8),8,true)); break;
      case 0x72: { const at=request[2]===0 ? 0 : 8; port.push(sumBlock(new TextEncoder().encode("VTPRO  r10  256K").slice(at,at+8),8,true,0x51)); break; }
      case 0x34: { const first=request[1]<<8|request[2],last=request[3]<<8|request[4]; port.push(sumBlock(memory.slice(first*16,(last+1)*16),16,false)); break; }
      case 0x52: expect(ai).toBe(true); port.push(sumBlock(entry,8,true)); break;
      case 0x6a: quit=true; port.push([0x5a,0x51]); break;
      default: throw new Error("unexpected VT command");
    }
  };
  const result=await downloadSerialDevice(port,{family:"pelagic-vtpro",modelCode:ai ? 0x4151 : 0x4245},null,null);
  expect(result.modelCode).toBe(ai ? 0x4151 : 0x4245);
  expect(result.serial).toBe("123456");
  expect(result.dives).toHaveLength(1);
  expect(result.dives[0].data.slice(8)).toEqual(new Uint8Array(48).fill(0x31));
  expect(quit).toBe(true);
  expect(port.events.at(-1)).toEqual(["close"]);
});

function d9Record(code) {
  const [date,time,interval,config,yearFirst] = code===0x15 ? [0x17,0x0d,0x1e,0x84,false]
    : code===0x1c ? [0x17,0x0d,0x22,0xc1+66,true]
    : code>=0x19 ? [0x13,0x0d,0x1e,0x65,true] : [0x11,0x0b,0x18,0x3a,false];
  const raw=new Uint8Array(config+20), view=new DataView(raw.buffer);
  view.setUint32(1,code===0x1c ? 0x18922062 : 0x1871c062,true); view.setUint16(9,1234,true);
  view.setUint16(time,2,true);
  raw[interval]=10;
  raw.set(yearFirst ? [0xea,7,11,29,12,34,56] : [12,34,56,0xea,7,11,29],date);
  raw.set([1,0,0x64,1,24,1,0],config);
  raw.set([0,1,0,0xd2,4,3,4,2,1,1,0,10,0],config+7);
  return raw;
}
function d9Frame(command,payload) {
  const out=[command,payload.length>>>8,payload.length&255,...payload];
  out.push(out.reduce((a,b)=>a^b,0)); return out;
}
for(const code of [0x0e,0x10,0x19]) test(`Suunto D9 cable variant ${code.toString(16)} retains identified layout`,async()=> {
  const raw=d9Record(code),start=0x19a,end=start+raw.length+4;
  const record=Uint8Array.from([start&255,start>>>8,end&255,end>>>8,...raw]);
  const port=new Port();
  port.exchange=(request)=> {
    expect(request.reduce((a,b)=>a^b,0)).toBe(0);
    const command=request[0]; let payload;
    if(command===0x0f) payload=[code,1,2,3];
    else {
      expect(command).toBe(5);
      const address=request[3]<<8|request[4],count=request[5];
      let bytes;
      if(address===(code>=0x19?0x24:0x23)) bytes=[1,2,3,4,0,0,0,0];
      else if(address===0x190) bytes=[start&255,start>>>8,1,0,end&255,end>>>8,start&255,start>>>8];
      else bytes=record.slice(address-start,address-start+count);
      payload=[...request.slice(3,6),...bytes];
    }
    if(code!==0x10) port.push(request);
    port.push(d9Frame(command,payload));
  };
  const result=await downloadSerialDevice(port,{family:"suunto-d9",modelCode:code},null,null);
  expect(result).toMatchObject({modelCode:code,serial:"01020304",firmware:"66051"});
  expect(result.dives).toHaveLength(1);
  expect(result.dives[0].parseError).toBeUndefined();
  expect(result.dives[0].dive.start).toBe("2026-11-29T12:34:56");
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(port.events).toContainEqual(["signals",{dataTerminalReady:false}]);
  expect(port.events.at(-1)).toEqual(["close"]);
});

test("Veo and VT saved parser contexts reject unknown model codes",()=> {
  const veo=new Uint8Array(64); veo.set([12,30,14],1); veo[5]=0x90;veo[7]=0x60;veo[42]=30;veo[47]=68;veo[54]=21;
  expect(parseDeviceDive(veo,{family:"pelagic-veo250",modelCode:0x424c}).start).toStartWith("2012-");
  const vt=new Uint8Array(64); vt.set([0x30,0x82,0,0x12,0x60]);vt[0x22]=0x40;vt[0x23]=0x80;vt[43]=20;vt[46]=68;vt[51]=21;
  expect(parseDeviceDive(vt,{family:"pelagic-vtpro",modelCode:0x4245}).start).toStartWith("2024-");
  for(const family of ["pelagic-veo250","pelagic-vtpro"]) expect(()=>parseDeviceDive(vt,{family,modelCode:65535})).toThrow("model code");
});


test("Suunto HelO2 and DX backups retain explicit format policies",()=> {
  const base=d9Record(0x15),padding=0x84+5;
  const helo2=new Uint8Array(base.length+12);
  helo2.set(base.slice(0,padding));helo2.fill(255,padding,padding+12);helo2.set(base.slice(padding),padding+12);
  const dxBase=d9Record(0x1c),event=dxBase.length-8;
  const dx=new Uint8Array(event+11);dx.set(dxBase.slice(0,event));
  dx[0x21]=5;dx[0x31]=0x80;
  for(let entry=0;entry<11;entry++) dx[0xc1+entry*6+1]=21;
  dx.set([6,0x80,0,21,10,2,1,1,0,10,0],event);
  for(const [modelCode,data,options] of [[0x15,helo2,{helo2ExtraBlock:true,extendedGasEvent:null}],[0x1c,dx,{helo2ExtraBlock:false,extendedGasEvent:true}]]) {
    const metadata={family:"suunto-d9",modelCode,serial:"01020304",parserContext:{family:"suunto-d9",...options}};
    expect(()=>parseDeviceDive(data,{family:"suunto-d9",modelCode})).toThrow();
    const dive=parseDeviceDive(data,metadata);
    expect(dive.start).toBe("2026-11-29T12:34:56");
    expect(dive.samples).toHaveLength(1);
    expect(dive.samples[0].depth).toBe(12.34);
    const saved=readSavedDives(backup({...metadata,dives:[{data,fingerprint:data.slice(1,8)}]}),parseDeviceDive);
    expect(saved.dives[0].dive).toEqual(dive);
    expect(JSON.parse(exportDeviceDiveJson([data],metadata)).dives).toHaveLength(1);
    for(const badCode of [null,256,65535]) expect(()=>parseDeviceDive(data,{...metadata,modelCode:badCode})).toThrow("8-bit modelCode");
  }
  dx[event+3]=32;
  expect(()=>parseDeviceDive(dx,{family:"suunto-d9",modelCode:0x1c,parserContext:{family:"suunto-d9",extendedGasEvent:true}})).toThrow();
});

function i450FreediveRecord() {
  const data = new Uint8Array(80);
  data.set([0x26,11,0x29],6);
  data.set([0x34,0x12],12);
  data.set([0x40,1,0x42,1],16);
  data.set([160,0,0,0,64,1],64);
  data.fill(255,76);
  return data;
}

test("i450T alternate freedive logbook retains explicit backup context through serial download", async () => {
  const data=i450FreediveRecord();
  const memory=new Uint8Array(0x40000).fill(255);
  memory.set([0x46,0x41,0,0x11,0x24],8);
  memory.set([0x40,4,0x40,4],0xe4);
  memory.set(data.slice(0,32),0x440);
  memory.set(data.slice(32),0x1400);
  const port=new Port();
  const addresses=[];
  port.exchange=(request)=>{
    const response=(payload)=>[0x5a,...payload,payload.reduce((sum,n)=>(sum+n)&255,0)];
    if(request[0]===0x84) port.push(response(new TextEncoder().encode("AQUAI450 \0\0 2048")));
    else if(request[0]===0xb1) {
      const address=((request[1]<<8)|request[2])*16;
      addresses.push(address);
      port.push(response(memory.slice(address,address+16)));
    } else if(request[0]===0x6a) port.push([0xa5]);
    else throw new Error(`unexpected command ${hex(request)}`);
  };
  const metadata={family:"pelagic-atom2",modelCode:0x4641,parserContext:{family:"pelagic-atom2",logbook:"i450t-freedive"}};
  const result=await downloadSerialDevice(port,metadata,null,null);
  expect(addresses).toContain(0xe0);
  expect(addresses).not.toContain(0x40);
  expect(result.parserContext).toEqual(metadata.parserContext);
  expect(result.dives).toHaveLength(1);
  expect(result.dives[0].parseError).toBeUndefined();
  expect(result.dives[0].dive.start).toBe("2026-11-29T12:34:00");
  expect(result.dives[0].dive.samples).toHaveLength(3);
  const loaded=readSavedDives(backup(result),parseDeviceDive);
  expect(loaded.dives[0].dive).toEqual(result.dives[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([result.dives[0].data],result)).dives).toHaveLength(1);
  expect(()=>parseDeviceDive(data,{...metadata,modelCode:0x4651})).toThrow("requires modelCode");
  expect(port.events.slice(-3)).toEqual([["cancel"],["writer-close"],["close"]]);
});
