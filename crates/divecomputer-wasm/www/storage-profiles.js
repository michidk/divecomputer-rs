export const storageChoices = [
  {label:"Garmin Descent (Garmin/Activity FIT files)",metadata:{family:"garmin-descent"}},
  {label:"Divesoft Freedom / Liberty (preserve disputed point fields)",metadata:{family:"divesoft-freedom",parserContext:{family:"divesoft-freedom",tail:"preserve"}}},
  {label:"Divesoft Freedom / Liberty (interpret ceiling and setpoint)",metadata:{family:"divesoft-freedom",parserContext:{family:"divesoft-freedom",tail:"ceiling-setpoint"}}},
  {label:"XDeep / Genz Black (one second per tick)",metadata:{family:"xdeep-black",parserContext:{family:"xdeep-black",timing:"tick-seconds"}}},
  {label:"XDeep / Genz Black (legacy five-second samples)",metadata:{family:"xdeep-black",parserContext:{family:"xdeep-black",timing:"legacy-five-seconds"}}},
];
