// Atomic Cobalt's documented raw USB identity and explicit transfer variants.
export const usbFilters = [{vendorId:0x0471,productId:0x0888}];
export const usbChoices = [
  {label:"Atomic Cobalt / Cobalt 2", short:"any-short",log:"dives"},
  {label:"Atomic Cobalt / Cobalt 2 (continue 64-byte transfers)",short:"continue64",log:"dives"},
  {label:"Atomic Cobalt simulator logs",short:"any-short",log:"simulator"},
  {label:"Atomic Cobalt simulator logs (continue 64-byte transfers)",short:"continue64",log:"simulator"},
];
