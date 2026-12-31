"use strict";
const id = key => document.getElementById(key);
const {profiles, check, filter} = JSON.parse(id("payload").textContent);
const labels = {
  mmc1:"MMC1", surom:"SUROM / SXROM", mmc2:"MMC2", mmc4:"MMC4",
  mmc3:"MMC3", mmc6:"MMC6", nsf:"NSF", "nes-event":"NES-EVENT",
  fme7:"FME-7", sunsoft5b:"Sunsoft 5B", vrc1:"VRC1", vrc2a:"VRC2a",
  vrc2:"VRC2b / c", vrc4:"VRC4", vrc6:"VRC6"
};
const request=check.request;
const fmt=n=>n.toLocaleString("en-US");
const bytes=n=>n%1024?fmt(n)+" B":fmt(n/1024)+" KiB";
const sign=(e,on)=>e.setAttribute("aria-pressed",String(on));
const make=(tag,parent,content,css)=>{
  const el=document.createElement(tag);
  if(css) el.className=css;
  if(content!==undefined) el.textContent=content;
  parent.appendChild(el);
  return el;
};
const checked=Boolean(request?.mapper!=null);
const init=(()=>{
  if(!request)return [512,512];
  const {prg_bytes:p,chr_bytes:c}=request;
  return p>0 && p%16384===0 && c%8192===0 && Math.max(p,c)<=65536*1024 ? [p/1024,c/1024] : [512,512];
})();
let selected="mmc3";
if((filter || checked) && check.profiles.length) selected=check.profiles[0].name;
if(checked || filter || request){
  id("check").hidden=false;
  const title=[];
  if(checked) title.push(request.format+" · Mapper "+request.mapper+(request.submapper===null?"":"."+request.submapper));
  if(filter) title.push("Filter "+filter.toUpperCase());
  if(request) title.push(bytes(request.prg_bytes)+" PRG + "+bytes(request.chr_bytes)+" CHR ROM");
  id("checkTitle").textContent=title.join(" · ");
  id("checkStatus").textContent=check.status.replaceAll("_"," ");
  if(request && (init[0]*1024!==request.prg_bytes || init[1]*1024!==request.chr_bytes)){
    make("p",id("checkNotes"),"This image uses a size outside the planning grid. The calculator starts at 512 + 512.");
  }
  for(const note of [...check.conflicts,...check.confirm,...check.guidance]){
    make("p",id("checkNotes"),note);
  }
  make("p",id("checkNotes"),"The calculator below compares sizes across all profiles. Editing it leaves this original result unchanged.");
}
const rows=[];
const order=["mmc3","mmc6","fme7","vrc4","mmc1","surom","mmc2","mmc4","nsf","nes-event","sunsoft5b","vrc1","vrc2a","vrc2","vrc6"];
for(const p of [...profiles].sort((a,b)=>order.indexOf(a.name)-order.indexOf(b.name))){
  const row=make("tr",id("rows"));
  row.dataset.name=p.name;
  const label=make("th",row);
  label.scope="row";
  const button=make("button",label,labels[p.name] || p.name.toUpperCase());
  button.setAttribute("aria-controls","picked headroom");
  make("small",label,p.ids.join(" / "));
  for(const [kind,n] of [["prg",p.max_prg_kib],["chr",p.max_chr_kib]]){
    const cell=make("td",row,n?fmt(n):"RAM",kind);
    const bar=make("i",make("span",cell));
    bar.style.width=(n/512*100)+"%";
    if(!n)cell.setAttribute("aria-label","CHR RAM board, no CHR ROM");
  }
  const result=make("td",row);
  row.addEventListener("click",()=>{ selected=p.name; render() });
  rows.push({p,row,button,result});
}

function inspect(p,prg,chr){
  id("picked").textContent=labels[p.name] || p.name.toUpperCase();
  id("mapperId").textContent="iNES "+p.ids.join(" / ");
  id("note").textContent=p.note;
  const area=id("headroom");
  area.replaceChildren();
  for(const [kind,max,want] of [["PRG",p.max_prg_kib,prg],["CHR",p.max_chr_kib,chr]]){
    const line=make("div",area);
    make("span",line,kind+" · "+(max?fmt(max)+" KiB":"RAM only"));
    const delta=max-want;
    const text=want===null?"—":kind==="CHR"&&want===0?"RAM requested":delta===0?"At limit":fmt(Math.abs(delta))+" KiB "+(delta<0?"over":"free");
    make("b",line,text,want!==null&&delta<0?"over":"");
  }
  const choice=p.name==="mmc3"?(chr===0?"cloudwake":"views-staged"):p.name==="vrc4"?"meridian":"";
  id("commands").hidden=!choice;
  if(choice)id("command").textContent="forge new Flight --example "+choice;
}

function valid(e){
  return e.validity.valid && Number.isInteger(e.valueAsNumber);
}
function render(){
  const okay=valid(id("prg"))&&valid(id("chr"));
  const prg=okay?id("prg").valueAsNumber:null;
  const chr=okay?id("chr").valueAsNumber:null;
  const matches=[];
  id("errors").hidden=okay;
  id("errors").textContent=okay?"":"Enter PRG in multiples of 16 KiB and CHR in multiples of 8 KiB up to 65,536 KiB. Use 0 CHR for RAM.";
  for(const el of document.querySelectorAll("[data-plan]")){
    sign(el,okay&&el.dataset.plan===[prg,chr].join(","));
  }
  for (const {p,row,button,result} of rows){
    const on=p.name===selected;
    sign(button,on);
    row.classList.toggle("selected",on);
    if(on)inspect(p,prg,chr);
    const over=[];
    if(prg>p.max_prg_kib)over.push("PRG");
    if(chr>p.max_chr_kib)over.push("CHR");
    const fits=okay&&!over.length;
    if(fits)matches.push(labels[p.name]||p.name.toUpperCase());
    result.textContent=okay?(fits?"Fits":"Over"):"—";
    result.classList.toggle("ok",fits);
    if(okay&&over.length)make("small",result,over.join(" + "));
    if(fits&&chr===0)make("small",result,"PRG only");
  }
  const n=matches.length;
  id("fits").textContent=okay?n:"—";
  id("total").textContent="/ "+profiles.length;
  id("fits").parentElement.classList.toggle("ok",n>0);
  id("summary").textContent=!okay?"Check both sizes":!n?(chr===0?"No profile has enough PRG ROM":"No listed profile fits both ROMs"):
    chr===0?"Profiles within the PRG limit":n===1?"One profile fits both ROMs":"Profiles within both ROM limits";
  let msg;
  if(!okay)msg="The size comparison will resume when the entries are valid.";
  else if(Math.max(prg,chr)>512)msg="At least one requested image exceeds the 512 KiB flash chip on the Lite.";
  else if(chr===0)msg="Only the PRG size is compared. Confirm that the exact board supports 8 KiB of writable CHR RAM.";
  else if(!n)msg="MMC3, MMC6 and FME-7 reach 512 + 256. VRC4 reaches 256 + 512 if the ninth CHR bit is wired.";
  else if(n===1&&matches[0]==="VRC4")msg="VRC4 can address these sizes. Confirm the exact submapper and CHR A18 wiring with RetroStage.";
  else if(n>6)msg=fmt(n)+" profiles pass the ROM size check. Confirm the exact mapper and board requirements.";
  else msg=matches.join(", ")+". Check the board revision before programming.";
  id("guidance").textContent=msg;
}
function sizes(p,c){id("prg").value=p;id("chr").value=c;render()}
for(const el of document.querySelectorAll("[data-plan]")){
  el.addEventListener("click",()=>sizes(...el.dataset.plan.split(",")));
}
for(const el of [id("prg"),id("chr")])el.addEventListener("input",render);
id("reset").addEventListener("click",()=>sizes(...init));

function page(n){
  id("page").value=n;
  n=id("page").valueAsNumber;
  id("pageLabel").textContent=n;
  const extra=n>=256;
  const inner=n&255;
  const hex="$"+inner.toString(16).toUpperCase().padStart(2,"0");
  const bits=id("binary");
  bits.replaceChildren();
  for(let i=8;i>=0;i--){
    const bit=(n>>i)&1;
    make("span",bits,bit,bit?(i===8?"missing":"high"):"");
  }
  for(const el of document.querySelectorAll("[data-page]"))sign(el,Number(el.dataset.page)===n);
  id("meaning").textContent=extra?
    "Page "+n+" is out of range. Writing its low byte "+hex+" to an MMC3 1 KiB register selects page "+inner+".":
    "Page "+n+" is reachable. Write "+hex+" to an MMC3 1 KiB register.";
  id("inner").textContent="Page "+inner;
  id("outer").textContent="Page "+n;
}
id("page").addEventListener("input",e=>page(e.target.value));
for(const el of document.querySelectorAll("[data-page]"))el.addEventListener("click",()=>page(el.dataset.page));
sizes(...init);
page(256);
