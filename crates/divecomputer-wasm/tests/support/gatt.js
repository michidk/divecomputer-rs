import {expect} from "bun:test";
export class Characteristic extends EventTarget {
  properties={}; listeners=0;
  addEventListener(...args){this.listeners++;super.addEventListener(...args);}
  removeEventListener(...args){this.listeners--;super.removeEventListener(...args);}
  async startNotifications(){if(this.failSubscribe)throw new Error("subscription rejected");return this;}
  async writeValueWithResponse(bytes){expect(this.properties.write).toBe(true);this.exchange(bytes);}
  async writeValueWithoutResponse(bytes){expect(this.properties.writeWithoutResponse).toBe(true);expect(this.properties.write).not.toBe(true);this.exchange(bytes);}
  push(bytes){this.value=new DataView(Uint8Array.from(bytes).buffer);this.dispatchEvent(new Event("characteristicvaluechanged"));}
}
