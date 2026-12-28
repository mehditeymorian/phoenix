(atx_heading) @markup.heading
(setext_heading) @markup.heading
[(link_title) (indented_code_block) (fenced_code_block)] @markup.raw
(link_destination) @markup.link
(link_label) @markup.link
[(list_marker_plus) (list_marker_minus) (list_marker_star) (list_marker_dot) (list_marker_parenthesis) (thematic_break)] @keyword
[(block_continuation) (block_quote_marker)] @comment
