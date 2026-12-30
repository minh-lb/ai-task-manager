"use client";
import { useEffect,useRef,useState } from "react";
import { getOperation } from "../../lib/operations";
import { eventDisposition,parseEventFrame,type S } from "./model";

/** Events invalidate authoritative GET snapshots only. They never set status. */
export function useEventRefresh(cursor:number|null|undefined,invalidate:()=>void,snapshotToken?:unknown){
  const latest=useRef(cursor??0);
  const resetFromSnapshot=useRef(false);
  const callback=useRef(invalidate);
  const [mode,setMode]=useState<"connecting"|"live"|"polling">("connecting");
  useEffect(()=>{callback.current=invalidate;},[invalidate]);
  useEffect(()=>{
    if(cursor==null)return;
    latest.current=resetFromSnapshot.current?cursor:Math.max(latest.current,cursor);
    resetFromSnapshot.current=false;
  },[cursor,snapshotToken]);
  const enabled=cursor!=null;
  useEffect(()=>{
    if(!enabled)return;
    let disposed=false,socket:WebSocket|null=null,attempt=0;
    let reconnectTimer:ReturnType<typeof setTimeout>|undefined,refreshTimer:ReturnType<typeof setTimeout>|undefined,watchdog:ReturnType<typeof setTimeout>|undefined;
    const controller=new AbortController();
    function refresh(){
      if(disposed||refreshTimer)return;
      refreshTimer=setTimeout(()=>{refreshTimer=undefined;if(!disposed)callback.current();},100);
    }
    async function replay(){
      if(disposed)return;
      try{
        let after=latest.current;
        for(let i=0;i<10;i++){
          const data=await getOperation<S["EventsResponse"]>("/events?limit=100&after="+after,controller.signal);
          if(disposed)return;
          for(const event of data.items){
            // Missing history or cursor changes require a fresh snapshot.
            if(eventDisposition(after,event.seq)==="gap"){resetFromSnapshot.current=true;refresh();return;}
            after=Math.max(after,event.seq);
          }
          latest.current=Math.max(latest.current,after);
          if(after>=data.latestCursor||data.nextCursor<=after&&data.items.length===0)break;
        }
      }catch{resetFromSnapshot.current=true;/* expired/missing cursor: GET snapshots restore current state */}
      refresh();
    }
    function reconnect(){
      if(disposed||reconnectTimer)return;
      const delay=Math.min(15000,500*2**Math.min(attempt++,5))+Math.floor(Math.random()*200);
      reconnectTimer=setTimeout(()=>{reconnectTimer=undefined;connect();},delay);
    }
    function fallback(){
      if(disposed)return;
      setMode("polling");void replay();reconnect();
    }
    function armTimeout(active:WebSocket,delay:number){
      clearTimeout(watchdog);
      watchdog=setTimeout(()=>{if(!disposed&&socket===active)active.close();},delay);
    }
    function connect(){
      if(disposed)return;
      try{
        const scheme=location.protocol==="https:"?"wss:":"ws:";
        const active=new WebSocket(scheme+"//"+location.host+"/api/v1/events/ws");socket=active;
        armTimeout(active,10000);
        active.onopen=()=>{if(!disposed){armTimeout(active,10000);active.send(JSON.stringify({type:"subscribe",after:latest.current}));}};
        active.onmessage=message=>{
          if(disposed||socket!==active)return;
          const frame=typeof message.data==="string"?parseEventFrame(message.data):null;
          if(!frame||frame.type==="resync_required"){resetFromSnapshot.current=true;refresh();active.close();return;}
          armTimeout(active,45000);
          if(frame.type==="event"){
            const disposition=eventDisposition(latest.current,frame.event.seq);
            if(disposition==="duplicate")return;
            if(disposition==="gap"){active.close();return;}
            latest.current=frame.event.seq;refresh();
          }else if(frame.type==="ready"){
            if(frame.cursor>latest.current){active.close();return;}
            attempt=0;setMode("live");
          }else if(frame.type==="heartbeat"&&frame.cursor>latest.current){active.close();}
        };
        active.onerror=()=>active.close();
        active.onclose=()=>{if(socket===active){clearTimeout(watchdog);socket=null;fallback();}};
      }catch{fallback();}
    }
    connect();
    return()=>{disposed=true;controller.abort();clearTimeout(reconnectTimer);clearTimeout(refreshTimer);clearTimeout(watchdog);socket?.close();};
  },[enabled]);
  return mode;
}
