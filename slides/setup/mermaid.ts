import { defineMermaidSetup } from '@slidev/types'

// plain boxes in the deck's ink and paper colours
export default defineMermaidSetup(() => ({
  theme: 'base',
  themeVariables: {
    fontFamily: 'IBM Plex Sans',
    fontSize: '15px',
    primaryColor: '#fbfbf9',
    primaryBorderColor: '#1d1f21',
    primaryTextColor: '#1d1f21',
    lineColor: '#44594e',
    edgeLabelBackground: '#fbfbf9',
  },
}))
