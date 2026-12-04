// USB identities established in docs/spec/transports/usb-hid.md.
export const hidFilters = [
  ...[0x0030, 0x0033, 0x0035, 0x0036].map(productId => ({vendorId:0x1493, productId})),
  {vendorId:0xc251, productId:0x2006},
  ...[0x3201, 0x3211, 0x4201].map(productId => ({vendorId:0x2e6c, productId})),
];
export const hidChoices = [
  {label:"Suunto EON Steel / Core / D5 / Steel Black", family:"suunto-eonsteel", handshake:null, filters:hidFilters.filter(f=>f.vendorId===0x1493)},
  {label:"Scubapro / Uwatec Aladin Square / G2 / HUD (with handshake)", family:"uwatec-smart", handshake:"required", filters:hidFilters.filter(f=>f.vendorId!==0x1493)},
  {label:"Scubapro / Uwatec Aladin Square / G2 / HUD (without handshake)", family:"uwatec-smart", handshake:"skip", filters:hidFilters.filter(f=>f.vendorId!==0x1493)},
];
