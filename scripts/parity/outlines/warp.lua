-- warp.py's two made-up warps, with the outline natives: the fields
-- outline:warped takes stand for warp.py's loops.

local FRAME = 1000 / 24

local function placed(line)
  local tags, text = visub.split_tags(line.text)
  local pos = visub.tag_args(tags, "pos")
  local x, y = tonumber(pos[1]), tonumber(pos[2])
  local style = line.style_info
  local an = math.tointeger(tonumber((visub.tag_args(tags, "an") or {style.alignment})[1]))
  local outline = visub.text_outline(text, style.font_name, style.font_size, {
    scale_x = style.scale_x,
    spacing = style.spacing,
    align = an == 9 and "right" or "center",
    step = 1.5,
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
    local first = visub.outline_from({moved:contours()[1]})
    events[#events + 1] = {
      text = ("{\\an7\\pos(%.2f,%.2f)\\p1}"):format(left, top) .. moved:drawing()
        .. "{\\p0}|" .. first:drawing{dx = left, dy = top},
      start_time = line.start_time + t,
      end_time = ends(line, i),
    }
  end
  return events
end
