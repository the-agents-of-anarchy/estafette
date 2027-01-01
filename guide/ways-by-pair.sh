#!/bin/sh
traces="${XDG_DATA_HOME:-$HOME/.local/share}/estafette/traces"
ls "$traces" | sed -n 's/-estafette\.events\.jsonl.*//p' | sort -u | while read -r run; do
  sed -n p "$traces/$run-estafette.events.jsonl.1" "$traces/$run-estafette.events.jsonl" 2>/dev/null
done | jq -nrR '
reduce (inputs | fromjson?) as $event ({open: {}, ended: [], names: {}};
  if $event.event == "peers.entry_created" then .names[$event.peer] = $event.handle
  elif $event.connection == null then .
  else ($event.run + ":" + ($event.connection | tostring)) as $connection
  | if $event.event == "transport.connection_opened" then
      (if .open[$connection] then .ended += [.open[$connection]] else . end)
      | .open[$connection] = {node: $event.node, peer: $event.peer, ways_taken: {}, opened_at_ms: $event.wall_ms}
    elif $event.event == "transport.path_selected" and .open[$connection] then
      .open[$connection].ways_taken[$event.kind] = true
    elif $event.event == "transport.connection_closed" and .open[$connection] then
      .ended += [.open[$connection] + {lasted_s: (($event.wall_ms - .open[$connection].opened_at_ms) / 1000)}]
      | del(.open[$connection])
    else . end
  end)
| .names as $names
| "no-name" as $unnamed
| (.ended + [.open[]])
| map(. + {from: ($names[.node] // $unnamed), to: ($names[.peer] // $unnamed), over_a_minute: ((.lasted_s // infinite) > 60)})
| def row($from; $to):
    [$from, $to, length,
      (map(select(.ways_taken.direct)) | length),
      (map(select(.ways_taken.relay)) | length),
      (map(select(.over_a_minute)) | length),
      (map(select(.over_a_minute and .ways_taken.direct)) | length)]
    | @tsv;
  "from\tto\tconnections\tdirect\trelay\tover-60-s\tover-60-s-direct",
  (group_by([.from, .to])[]
    | row(if .[0].from == $unnamed then "this session" else .[0].from end; .[0].to)),
  (map(select(.from != $unnamed and .to != $unnamed and .from != .to))
    | row("all named"; "all other named"))'
