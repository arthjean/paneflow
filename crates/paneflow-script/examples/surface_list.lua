local items = {
  "Ada",
  "Grace",
  "Linus",
  "Margaret",
}

paneflow.surface_type {
  name = "example_list",
  title = "People",
  description = "A persistent list with keyboard and mouse controls.",

  create = function(self)
    self.state.selected = self.state.selected or 1
    self.cache.ticks = 0
    self:every(0.1, function()
      self.cache.ticks = self.cache.ticks + 1
      self:redraw()
    end)
  end,

  key = function(self, event)
    local step = ({ up = -1, down = 1, k = -1, j = 1 })[event.key]
    if step then
      self.state.selected = math.max(1, math.min(#items, self.state.selected + step))
      self:redraw()
    end
  end,

  on = {
    theme = function(self, theme)
      self.cache.theme = theme.dark and "dark" or "light"
    end,
    mouse = function(self, event)
      if event.kind == "press" and self.cache.list then
        self.state.selected = self.cache.list:at(event.y - 1) or self.state.selected
        self:redraw()
      end
    end,
  },

  draw = function(self, frame)
    local header, contents = frame:cut_top(1)
    local footer, list = contents:cut_bottom(1)
    header:print(1, 1, "People")
    footer:print(1, 1, "Tick " .. self.cache.ticks .. " " .. (self.cache.theme or ""))
    local selected = self.state.selected
    local lines = {}
    for index, item in ipairs(items) do
      lines[index] = (selected == index and "> " or "  ") .. item
    end
    self.cache.list = list:list {
      items = lines, selected = selected,
      selected_style = paneflow.tui.style {
        bold = true, fg = { light = "#12508d", dark = "#79b8ff" },
      },
    }
  end,
}
