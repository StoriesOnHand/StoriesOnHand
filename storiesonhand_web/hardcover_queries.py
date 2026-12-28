"""Hardcover operations for Stories on Hand's book and edition matching."""

SEARCH_FIELD_OPTIONS_QUERY = """
query FindBookCandidates($query: String!, $queryType: String!, $page: Int!,
                         $limit: Int!, $fields: String, $weights: String) {
  search(query_type: $queryType, query: $query, fields: $fields,
         weights: $weights, page: $page, per_page: $limit) { results error }
}
"""

# Project only the information used to identify editions and display a work.
_WORK = """
fragment MatchedWork on books {
  id title alternative_titles canonical_id compilation users_count
  release_date rating description cached_image cached_tags
  contributions(where: {contribution: {_eq: "Author"}}) { author { name } }
  editions(limit: 24, order_by: [{users_count: desc}, {id: asc}]) {
    isbn_13 isbn_10 title original_book_id compilation language { code2 code3 }
  }
}
"""
_VISIBLE = '{state: {_in: ["normalized", "normalizing"]}, canonical_id: {_is_null: true}}'
_AUTHORSHIP = ('{contributable_type: {_eq: "Book"}, _or: [{contribution: {_eq: "Author"}}, '
               '{contribution: {_is_null: true}}], book: ' + _VISIBLE + '}')

SERIES_BOOKS_BY_ID_QUERY = """
query GetSeriesBooks($seriesId: Int!, $offset: Int!, $limit: Int!) {
  series(where: {id: {_eq: $seriesId}}) {
    id primary_books_count
    book_series(offset: $offset, limit: $limit,
                order_by: [{position: asc_nulls_last}, {book_id: asc}],
                where: {book: """ + _VISIBLE + """}) {
      compilation position book { ...MatchedWork }
    }
  }
}
""" + _WORK

AUTHOR_BOOKS_BY_ID_QUERY = """
query AuthorWorks($authorId: Int!, $offset: Int!, $limit: Int!) {
  authors(where: {id: {_eq: $authorId}}) {
    id
    contributions_aggregate(where: """ + _AUTHORSHIP + """) { aggregate { count } }
    contributions(limit: $limit, offset: $offset, where: """ + _AUTHORSHIP + """,
                  order_by: [{book: {id: asc}}, {id: asc}]) {
      contribution book { ...MatchedWork }
    }
  }
}
""" + _WORK
