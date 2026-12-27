-- warp.py's three made-up warps, with the outline natives: the fields
-- outline:warped takes stand for warp.py's loops.

local FRAME = 1000 / 24

local function placed(line, coarse)
  local tags, text = moosub.split_tags(line.text)
  local pos = moosub.tag_args(tags, "pos")
  local x, y = tonumber(pos[1]), tonumber(pos[2])
  local style = line.style_info
  local an = math.tointeger(tonumber((moosub.tag_args(tags, "an") or {style.alignment})[1]))
  local outline = moosub.text_outline(text, style.font_name, style.font_size, {
    scale_x = style.scale_x,
    spacing = style.spacing,
    align = an == 9 and "right" or "center",
    step = coarse and 3.0 or 1.5,
    tolerance = coarse and 0.4 or 0.0,
    keep_specks = not coarse,
  })
  local squeeze = (line.play_res.x / line.play_res.y) / (4 / 3)
  local width = outline.width * squeeze
  local left = x - (an == 9 and 1 or 0.5) * width
  local top = y - (an == 9 and 0 or 0.5) * outline.height
  return outline:scaled(squeeze, 1), left, top
end

local function frames(line)
  local count = math.ceil((line.end_time - line.start_time) / FRAME)
  local list = {}
  for i = 0, count - 1 do
    list[#list + 1] = {i, math.floor(i * FRAME + 0.5)}
  end
  return list
end

local function ends(line, i)
  return math.min(line.start_time + math.floor((i + 1) * FRAME + 0.5), line.end_time)
end

function ripple(line, args)
  local amp, wavelength = args.amp or 2.0, args.wavelength or 40.0
  local outline, left, top = placed(line)
  local k = 2 * math.pi / wavelength
  local events = {}
  for _, frame in ipairs(frames(line)) do
    local i, t = frame[1], frame[2]
    local a = amp / (1 + i)
    local moved = outline:warped({
      frame = "absolute",
      offset = {left, top},
      waves = {
        {axis = "x", amp = a, kx = k, ky = 0.5 * k, w = 0.01},
        {axis = "y", amp = a, kx = -0.8 * k, w = 0.02, phase = 2.0},
      },
    }, t)
    events[#events + 1] = {
      text = ("{\\an7\\pos(%.2f,%.2f)\\p1}"):format(left, top) .. moved:drawing(),
      start_time = line.start_time + t,
      end_time = ends(line, i),
    }
  end
  return events
end

function swell(line, args)
  local grow = args.grow or 1.0
  local outline, left, top = placed(line)
  local cx, cy = outline:centroid()
  local events = {}
  for _, frame in ipairs(frames(line)) do
    local i, t = frame[1], frame[2]
    local s = 0.02 * i
    local moved = outline:warped({
      origin = {cx, cy},
      stretch = {s, s},
      push = {0, -i},
      normal = grow * i,
      waves = {{axis = "x", amp = 0.5, ky = 0.3, w = 0.004}},
    }, t)
    local first = moosub.outline_from({moved:contours()[1]})
    events[#events + 1] = {
      text = ("{\\an7\\pos(%.2f,%.2f)\\p1}"):format(left, top) .. moved:drawing()
        .. "{\\p0}|" .. first:drawing{dx = left, dy = top},
      start_time = line.start_time + t,
      end_time = ends(line, i),
    }
  end
  return events
end

function rim(line, args)
  local grow = args.grow or -0.6
  local outline, left, top = placed(line, true)
  local l, t, r, b = outline:bounds()
  local k, w = 2 * math.pi / 40, 2 * math.pi / 450
  local head = ("{\\an7\\pos(%.2f,%.2f)"):format(left, top)
  local events = {}
  for _, frame in ipairs(frames(line)) do
    local i, at = frame[1], frame[2]
    local moved = outline:warped({
      origin = {(l + r) / 2, (t + b) / 2},
      normal = grow * (i + 1),
      waves = {
        {axis = "x", amp = 1, kx = 0.8 * k, ky = 0.6 * k, w = w},
        {axis = "y", amp = 1, kx = -0.6 * k, ky = 0.8 * k, w = 1.3 * w, phase = 1.0},
      },
    }, at)
    local here = moved:drawing()
    events[#events + 1] = {
      text = head .. "\\p1}" .. here,
      start_time = line.start_time + at,
      end_time = ends(line, i),
      layer = line.layer,
    }
    events[#events + 1] = {
      text = head .. "\\clip(1," .. moved:drawing{dx = left, dy = top} .. ")\\p1}" .. here,
      start_time = line.start_time + at,
      end_time = ends(line, i),
      layer = line.layer + 1,
    }
  end
  return events
end
