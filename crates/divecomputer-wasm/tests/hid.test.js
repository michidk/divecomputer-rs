// Specification-derived HID reports and device records, not captured hardware.
import {expect,test} from "bun:test";
import init,{downloadHidDevice,parseDeviceDive,exportDeviceDiveJson} from "../www/pkg/divecomputer_wasm.js";
import {readSavedDives} from "../www/files.js";
import {backup} from "./support/serial.js";
await init({module_or_path:await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm",import.meta.url)).arrayBuffer()});
const le32=n=>[n&255,n>>>8&255,n>>>16&255,n>>>24&255];
const text=s=>Array.from(new TextEncoder().encode(s));
class Hid extends EventTarget {
  opened=false;events=[];
  constructor(vendorId,productId){super();Object.assign(this,{vendorId,productId,productName:"Synthetic USB computer"});}
  async open(){this.events.push("open");this.opened=true;}
  async close(){this.events.push("close");this.opened=false;}
  async sendReport(id,bytes){this.events.push(["send",id,Array.from(bytes)]);this.exchange(id,Uint8Array.from(bytes));}
  report(id,bytes){const buffer=new Uint8Array(bytes.length+5);buffer.set(bytes,3);const event=new Event("inputreport");Object.assign(event,{reportId:id,data:new DataView(buffer.buffer,3,bytes.length)});this.dispatchEvent(event);}
}
function smartDevice(handshake,{malformed=false,overflow=false}={}) {
  const device=new Hid(0x2e6c,0x3201),raw=new Uint8Array(84);raw.set([0xa5,0xa5,0x5a,0x5a]);raw.set(le32(84),4);raw.set(le32(100),8);
  const script=handshake==="required"?[[[0x1b],[1]],[[0x1c,0x10,0x27,0,0],[1]]]:[];
  script.push([[0x10],[0x32]],[[0x14],le32(12345)],[[0x1a],le32(200)],[[0xc6,...le32(0),0x10,0x27,0,0],le32(84)],[[0xc4,...le32(0),0x10,0x27,0,0],[...le32(88),...raw]]);
  device.exchange=(id,bytes)=> {
    expect(id).toBe(0);expect(bytes.length).toBe(32);const [command,response]=script.shift();expect(Array.from(bytes.slice(1,1+bytes[0]))).toEqual(command);expect(bytes.slice(1+bytes[0]).every(b=>b===0)).toBe(true);
    if(malformed){device.report(0,new Uint8Array(63));return;}
    for(let i=0;i<(overflow?257:1);i++)for(let offset=0;offset<response.length;offset+=63){const payload=response.slice(offset,offset+63),report=new Uint8Array(64);report[0]=payload.length;report.set(payload,1);device.report(0,report);}
  };
  return {device,script,raw};
}
for(const handshake of ["required","skip"])test(`Uwatec HID ${handshake} handshake downloads and restores clock context`,async()=> {
  const fake=smartDevice(handshake),result=await downloadHidDevice(fake.device,handshake,null,null);
  expect(fake.script).toHaveLength(0);expect(result.modelCode).toBe(0x32);expect(result.serial).toBe("12345");expect(result.parserContext.deviceTicks).toBe(200);expect(result.dives).toHaveLength(1);expect(result.dives[0].parseError).toBeUndefined();
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);expect(JSON.parse(exportDeviceDiveJson([fake.raw],result)).dives).toHaveLength(1);expect(fake.device.events.at(-1)).toBe("close");
});
test("HID rejects malformed reports and queue overflow, then closes the device",async()=> {
  for(const options of [{malformed:true},{overflow:true}]){const fake=smartDevice("skip",options);await expect(downloadHidDevice(fake.device,"skip",null,null)).rejects.toThrow(options.malformed?"unexpected length":"queue overflow");expect(fake.device.events.at(-1)).toBe("close");}
});
test("unknown USB devices, ambiguous startup and already opened HID devices are rejected",async()=> {
  const unknown=new Hid(1,2);await expect(downloadHidDevice(unknown,null,null,null)).rejects.toThrow("identity");expect(unknown.events).toEqual([]);
  const fake=smartDevice("skip");await expect(downloadHidDevice(fake.device,null,null,null)).rejects.toThrow("handshake");expect(fake.device.events).toEqual([]);
  fake.device.opened=true;await expect(downloadHidDevice(fake.device,"skip",null,null)).rejects.toThrow("already open");expect(fake.device.events).toEqual([]);
});
function suunto() {
  const device=new Hid(0x1493,0x0030),file=[...text("SBEM"),0,0,0,0];
  for(const [id,path,format,bytes] of [[1,"Header.Duration","uint32",le32(30)],[2,"Samples+Sample.Time","duint16,precision=3",[0xe8,3]],[3,"Samples.Sample.Depth","uint16,precision=2",[0xd2,4]]]) {
    const descriptor=text(`<PTH>sml.DeviceLog.${path}\n<FRM>${format}`);file.push(0,descriptor.length+3,id,0,...descriptor,0,id,bytes.length,...bytes);
  }
  const version=new Uint8Array(48);version.set(text("12345678"),16);version.set([1,2,3,4],32);
  const path=name=>[0,0,0,0,...text(name),0],name="5F8A1B2C.LOG";
  const script=[
    [0,[2,0,42,0],Array.from(version)],
    [0x810,path("0:/dives"),[]],
    [0x910,[],[...le32(1),...le32(1),...le32(1),...le32(name.length),...text(name),0]],
    [0xa10,[],[]],
    [0x10,path("0:/dives/"+name),[]],
    [0x710,[],[0,0,0,0,...le32(file.length)]],
    [0x110,[...le32(1234),...le32(file.length)],[...le32(1234),...le32(file.length),...file]],
    [0x510,[],[]],
  ];let sequence=0;
  device.exchange=(id,bytes)=> {
    expect(id).toBe(0x3f);expect(bytes.length).toBe(63);const [command,request,response]=script.shift(),message=bytes.slice(1,1+bytes[0]),view=new DataView(message.buffer);
    expect(view.getUint16(0,true)).toBe(command);expect(view.getUint16(6,true)).toBe(sequence);expect(view.getUint32(2,true)).toBe(sequence?0x12340005:1);expect(Array.from(message.slice(12))).toEqual(request);
    const reply=Uint8Array.from([command&255,command>>>8,...le32(0x1234000a),sequence&255,sequence>>>8,...le32(response.length),...response]);sequence++;
    // Unrelated collection reports must not enter this protocol's stream.
    device.report(7,new Uint8Array(5));
    for(let at=0;at<reply.length;at+=62){const payload=reply.slice(at,at+62),report=new Uint8Array(63);report[0]=payload.length;report.set(payload,1);device.report(0x3f,report);}
  };
  return {device,script};
}
test("Suunto HID removes and restores report ID 3F across filesystem downloads",async()=> {
  const fake=suunto(),result=await downloadHidDevice(fake.device,null,null,null);
  expect(fake.script).toHaveLength(0);expect(result.serial).toBe("12345678");expect(result.firmware).toBe("01020304");expect(result.dives).toHaveLength(1);expect(result.dives[0].parseError).toBeUndefined();expect(result.dives[0].dive.samples[0].depth).toBe(12.34);
  expect(readSavedDives(backup(result),parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);expect(JSON.parse(exportDeviceDiveJson([result.dives[0].data],result)).dives).toHaveLength(1);expect(fake.device.events.at(-1)).toBe("close");
});
